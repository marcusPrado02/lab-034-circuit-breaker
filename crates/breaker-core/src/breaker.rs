use std::time::Duration;

use crate::config::{Config, ConfigError};
use crate::types::{Outcome, Permit, Phase, Reason, Rejected, Snapshot, Transition};
use crate::window::{Counts, Window};

/// Internal state of the breaker.
///
/// EN — Each variant carries exactly the data its phase needs, so an "open
/// breaker with probe counters" cannot even be written. `until` exists only
/// while open; `admitted` and `probes` only while half-open, and `probes` is
/// separate from the closed-phase window on purpose.
///
/// PT — Cada variante carrega exatamente os dados da sua fase, então um
/// "breaker open com contadores de sonda" nem pode ser escrito. `until` só
/// existe enquanto open; `admitted` e `probes` só enquanto half-open, e
/// `probes` é separado da janela da fase closed de propósito.
#[derive(Debug, Clone)]
enum State {
    Closed,
    Open { until: Duration },
    HalfOpen { admitted: u32, probes: Counts },
}

/// A circuit breaker as a pure state machine.
///
/// EN — Every method takes the current instant as a `Duration` from an
/// origin the caller picks. The breaker never reads a clock, never sleeps
/// and never spawns, so the same sequence of calls always gives the same
/// transitions, and a whole lifecycle fits in a test with literal times.
/// `generation` goes up on every transition and tags each `Permit`, so a
/// result from an older phase can be recognized and dropped.
///
/// PT — Todo método recebe o instante atual como um `Duration` a partir de
/// uma origem que o chamador escolhe. O breaker nunca lê relógio, nunca
/// dorme e nunca cria thread, então a mesma sequência de chamadas sempre dá
/// as mesmas transições, e um ciclo inteiro cabe num teste com tempos
/// literais. `generation` sobe a cada transição e marca cada `Permit`, para
/// que o resultado de uma fase antiga possa ser reconhecido e descartado.
#[derive(Debug, Clone)]
pub struct Breaker {
    cfg: Config,
    state: State,
    since: Duration,
    window: Window,
    generation: u64,
    rejected: u64,
}

impl Breaker {
    /// Builds a closed breaker at generation 0.
    ///
    /// EN — Validation happens here and only here: a `Breaker` that exists
    /// always holds a valid `Config`, so no other method needs to check it
    /// again. The window gets `window / bucket` slots.
    ///
    /// PT — A validação acontece aqui e só aqui: um `Breaker` que existe
    /// sempre tem um `Config` válido, então nenhum outro método precisa
    /// conferir de novo. A janela ganha `window / bucket` posições.
    pub fn new(cfg: Config) -> Result<Self, ConfigError> {
        cfg.validate()?;
        let window = Window::new(cfg.bucket, cfg.buckets());
        Ok(Self {
            cfg,
            state: State::Closed,
            since: Duration::ZERO,
            window,
            generation: 0,
            rejected: 0,
        })
    }

    /// The configuration this breaker was built with.
    ///
    /// PT: a configuração com que este breaker foi criado.
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The current phase, without the data each state carries.
    ///
    /// PT: a fase atual, sem os dados que cada estado carrega.
    pub fn phase(&self) -> Phase {
        match self.state {
            State::Closed => Phase::Closed,
            State::Open { .. } => Phase::Open,
            State::HalfOpen { .. } => Phase::HalfOpen,
        }
    }

    /// Asks to make a call at `now`. Closed-only for now.
    ///
    /// EN — Returns a tuple instead of queueing transitions inside: the
    /// caller sees any transition at the same point it gets the permit, and
    /// ignoring it means writing `_` on purpose. The core returns effects;
    /// the async shell decides what to do with them.
    ///
    /// PT — Devolve uma tupla em vez de enfileirar transições por dentro: o
    /// chamador vê a transição no mesmo ponto em que recebe a permissão, e
    /// ignorá-la exige escrever `_` de propósito. O núcleo devolve efeitos;
    /// a casca async decide o que fazer com eles.
    pub fn try_acquire(&mut self, now: Duration) -> (Result<Permit, Rejected>, Option<Transition>) {
        (Ok(self.permit(now)), None)
    }

    /// Hands back a permit without a result. Still a no-op.
    ///
    /// EN — Taking `Permit` by value consumes it: after this call it cannot
    /// be used again, which is the "exactly once" rule enforced by the type.
    ///
    /// PT — Receber `Permit` por valor o consome: depois desta chamada ele
    /// não pode ser usado de novo, que é a regra "exatamente uma vez"
    /// garantida pelo tipo.
    pub fn on_cancel(&mut self, permit: Permit) {
        let _ = permit;
    }

    /// A read-only view at `now`.
    ///
    /// EN — `now` is needed because the window and `retry_after` are both
    /// relative to time. In half-open, `admitted - probes.total` cannot
    /// underflow: a probe is counted in `probes` only after it was admitted.
    ///
    /// PT — `now` é necessário porque a janela e o `retry_after` dependem do
    /// tempo. Em half-open, `admitted - probes.total` não dá underflow: uma
    /// sonda só entra em `probes` depois de ter sido admitida.
    pub fn snapshot(&self, now: Duration) -> Snapshot {
        let (half_open_in_flight, retry_after) = match self.state {
            State::Closed => (0, None),
            // EN: saturating, so a late snapshot shows zero instead of panicking.
            // PT: saturating, então um snapshot atrasado mostra zero em vez de panic.
            State::Open { until } => (0, Some(until.saturating_sub(now))),
            State::HalfOpen { admitted, probes } => (admitted - probes.total, None),
        };
        Snapshot {
            phase: self.phase(),
            since: self.since,
            window: self.window.counts(now),
            half_open_in_flight,
            rejected: self.rejected,
            generation: self.generation,
            retry_after,
        }
    }

    /// Stamps a permit with the current generation and its start instant.
    ///
    /// PT: carimba uma permissão com a geração atual e o instante de início.
    fn permit(&self, now: Duration) -> Permit {
        Permit {
            generation: self.generation,
            started: now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// EN: milliseconds, so test timestamps read as plain numbers.
    /// PT: milissegundos, para os instantes dos testes lerem como números.
    pub(crate) fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// EN: small numbers so every scenario fits in a table: 10 buckets of
    /// 1 s, open after 4 calls at 50 %, 5 s in open, 2 probes.
    /// PT: números pequenos para cada cenário caber numa tabela: 10 baldes
    /// de 1 s, abre depois de 4 chamadas a 50 %, 5 s em open, 2 sondas.
    pub(crate) fn cfg() -> Config {
        Config {
            failure_rate_threshold: 50.0,
            slow_call_rate_threshold: 50.0,
            slow_call_duration: ms(1000),
            minimum_calls: 4,
            window: ms(10_000),
            bucket: ms(1_000),
            wait_in_open: ms(5_000),
            permitted_in_half_open: 2,
        }
    }

    #[test]
    fn new_rejects_invalid_config() {
        let bad = Config {
            minimum_calls: 0,
            ..cfg()
        };
        assert!(Breaker::new(bad).is_err());
    }

    #[test]
    fn starts_closed_at_generation_zero() {
        let b = Breaker::new(cfg()).unwrap();
        assert_eq!(b.phase(), Phase::Closed);
        assert_eq!(
            b.snapshot(ms(0)),
            Snapshot {
                phase: Phase::Closed,
                since: ms(0),
                window: Counts::default(),
                half_open_in_flight: 0,
                rejected: 0,
                generation: 0,
                retry_after: None,
            }
        );
    }

    #[test]
    fn closed_admits_and_stamps_the_permit() {
        let mut b = Breaker::new(cfg()).unwrap();
        let (res, tr) = b.try_acquire(ms(1234));
        let permit = res.expect("closed must admit");
        assert_eq!(tr, None);
        assert_eq!(permit.generation(), 0);
        assert_eq!(permit.started(), ms(1234));
        // EN: without this, #[must_use] on Permit warns, and -D warnings fails.
        // PT: sem isto, o #[must_use] do Permit avisa, e -D warnings falha.
        b.on_cancel(permit);
    }
}
