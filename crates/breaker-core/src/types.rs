use crate::window::Counts;
use std::time::Duration;

/// Read-only view of the breaker at one instant, for observers.
///
/// EN — A copy, not a reference: metrics and logs can keep it without
/// holding any lock on the breaker. `PartialEq` lets a test compare a whole
/// snapshot with one `assert_eq!`, so a field nobody thought to check still
/// breaks the test if it changes.
///
/// PT — Uma cópia, não uma referência: métricas e logs podem guardá-la sem
/// segurar lock nenhum do breaker. `PartialEq` deixa um teste comparar um
/// snapshot inteiro com um único `assert_eq!`, então um campo que ninguém
/// lembrou de checar ainda quebra o teste se mudar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snapshot {
    pub phase: Phase,
    /// EN: instant the current phase was entered.
    /// PT: instante em que a fase atual começou.
    pub since: Duration,
    /// EN: closed-phase window, aggregated at the snapshot instant.
    /// PT: janela da fase closed, agregada no instante do snapshot.
    pub window: Counts,
    /// EN: probes admitted but neither completed nor cancelled yet.
    /// PT: sondas admitidas que ainda não terminaram nem foram canceladas.
    pub half_open_in_flight: u32,
    /// EN: calls rejected since construction; never reset by a transition.
    /// PT: chamadas rejeitadas desde a criação; nenhuma transição zera.
    pub rejected: u64,
    pub generation: u64,
    /// EN: time left before probing; `Some` only while open.
    /// PT: tempo que falta para sondar; `Some` só enquanto open.
    pub retry_after: Option<Duration>,
}

/// The three phases of a circuit breaker.
///
/// EN — Closed lets calls through and records them; Open rejects them
/// without touching the downstream; HalfOpen lets a few probes through to
/// test whether the downstream has recovered.
///
/// PT — Closed deixa as chamadas passarem e as registra; Open as recusa sem
/// tocar no serviço de baixo; HalfOpen deixa passar algumas sondas para
/// testar se o serviço se recuperou.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// EN: calls flow; results feed the sliding window.
    /// PT: chamadas passam; os resultados alimentam a janela deslizante.
    Closed,
    /// EN: calls are rejected without reaching the downstream.
    /// PT: chamadas são recusadas sem chegar ao serviço de baixo.
    Open,
    /// EN: a fixed number of probe calls is let through to test recovery.
    /// PT: um número fixo de sondas passa para testar a recuperação.
    HalfOpen,
}

impl Phase {
    /// Stable snake_case name.
    ///
    /// EN — This is the domain string the demo sends on the wire. The
    /// manifest's `states` map is keyed by it, so renaming one breaks the
    /// screen without any compiler error.
    ///
    /// PT — É a string de domínio que a demo manda pelo fio. O mapa
    /// `states` do manifesto usa ela como chave, então renomear uma quebra a
    /// tela sem nenhum erro de compilação.
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Closed => "closed",
            Phase::Open => "open",
            Phase::HalfOpen => "half_open",
        }
    }
}

/// How a completed call is judged.
///
/// EN — There is no `Slow` variant: slowness is decided by the breaker from
/// the elapsed time and `slow_call_duration`, not by the caller.
///
/// PT — Não existe variante `Slow`: a lentidão é decidida pelo breaker a
/// partir do tempo decorrido e de `slow_call_duration`, não por quem chama.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Failure,
}

/// Why a call was not admitted.
///
/// EN — A rejection is a normal answer, not an error: the caller is
/// expected to fail fast or fall back.
///
/// PT — Uma recusa é uma resposta normal, não um erro: espera-se que quem
/// chamou falhe rápido ou use um plano B.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// EN: the circuit is open; probing starts in `retry_after`.
    /// PT: o circuito está aberto; a sondagem começa em `retry_after`.
    Open { retry_after: Duration },
    /// EN: half-open, and every probe slot is taken.
    /// PT: half-open, e todas as vagas de sonda estão ocupadas.
    HalfOpenFull,
}

/// Proof that a call was admitted. Must be handed back exactly once, through
/// `Breaker::on_result` or `Breaker::on_cancel`.
///
/// EN — `#[must_use]` catches a permit that is never handed back ("at least
/// once"); not being `Clone` plus being passed by value catches one handed
/// back twice ("at most once"). Fields are `pub(crate)`: callers can read
/// them but only the breaker can create a permit.
///
/// PT — `#[must_use]` pega a permissão que nunca é devolvida ("pelo menos
/// uma vez"); não ser `Clone` e ser passada por valor pega a devolvida duas
/// vezes ("no máximo uma vez"). Os campos são `pub(crate)`: quem usa pode
/// lê-los, mas só o breaker cria uma permissão.
///
/// Not `Clone`, so a result cannot be reported twice:
///
/// ```compile_fail
/// # use breaker_core::{Breaker, Config};
/// # use std::time::Duration;
/// let mut b = Breaker::new(Config::default()).unwrap();
/// let (permit, _) = b.try_acquire(Duration::ZERO);
/// let copy = permit.unwrap().clone(); // error: no method named `clone`
/// ```
#[derive(Debug, PartialEq, Eq)]
#[must_use = "a permit must be returned with on_result or on_cancel, or a half-open slot leaks"]
pub struct Permit {
    pub(crate) generation: u64,
    pub(crate) started: Duration,
}

impl Permit {
    /// EN: the breaker generation in which this permit was issued. A permit
    /// from an older generation is stale and its result is ignored.
    /// PT: a geração do breaker em que esta permissão foi emitida. Uma
    /// permissão de geração antiga está vencida e seu resultado é ignorado.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// EN: the instant at which the call was admitted; the breaker uses it
    /// to measure the call's duration.
    /// PT: o instante em que a chamada foi admitida; o breaker usa isso para
    /// medir a duração da chamada.
    pub fn started(&self) -> Duration {
        self.started
    }
}

/// Why a transition happened. Rates are percentages in [0, 100].
///
/// EN — Derives only `PartialEq`, not `Eq`: the rate variants carry an
/// `f64`, and `f64` is not `Eq` because `NaN != NaN`.
///
/// PT — Deriva só `PartialEq`, não `Eq`: as variantes de taxa carregam um
/// `f64`, e `f64` não é `Eq` porque `NaN != NaN`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reason {
    /// EN: closed → open, failure rate reached the threshold.
    /// PT: closed → open, a taxa de falha chegou ao limiar.
    FailureRate(f64),
    /// EN: closed → open, slow call rate reached the threshold.
    /// PT: closed → open, a taxa de chamadas lentas chegou ao limiar.
    SlowCallRate(f64),
    /// EN: open → half-open, `wait_in_open` has passed.
    /// PT: open → half-open, `wait_in_open` passou.
    WaitElapsed,
    /// EN: half-open → closed, the probes went well.
    /// PT: half-open → closed, as sondas foram bem.
    ProbesHealthy,
    /// EN: half-open → open, the probes went badly.
    /// PT: half-open → open, as sondas foram mal.
    ProbesUnhealthy,
}

impl Reason {
    /// EN: variant name without payload, for logs and the wire.
    /// PT: nome da variante sem o valor, para logs e para o fio.
    pub fn name(self) -> &'static str {
        match self {
            Reason::FailureRate(_) => "FailureRate",
            Reason::SlowCallRate(_) => "SlowCallRate",
            Reason::WaitElapsed => "WaitElapsed",
            Reason::ProbesHealthy => "ProbesHealthy",
            Reason::ProbesUnhealthy => "ProbesUnhealthy",
        }
    }
}

/// A phase change, as returned by the breaker.
///
/// EN — `generation` is the NEW one, so observers receiving transitions out
/// of order can discard stale ones.
///
/// PT — `generation` é a NOVA, então quem observa e recebe transições fora
/// de ordem pode descartar as velhas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transition {
    pub from: Phase,
    pub to: Phase,
    pub at: Duration,
    pub generation: u64,
    pub reason: Reason,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // EN: these strings travel to the screen through the demo; changing one
    // silently breaks the manifest's `states` map.
    // PT: estas strings vão até a tela pela demo; mudar uma quebra em
    // silêncio o mapa `states` do manifesto.
    #[test]
    fn phase_as_str_is_stable() {
        assert_eq!(Phase::Closed.as_str(), "closed");
        assert_eq!(Phase::Open.as_str(), "open");
        assert_eq!(Phase::HalfOpen.as_str(), "half_open");
    }

    // EN: built directly here because the test lives in the same crate and
    // sees the `pub(crate)` fields; outside the crate this would not compile.
    // PT: montado direto aqui porque o teste está no mesmo crate e enxerga os
    // campos `pub(crate)`; fora do crate isto não compilaria.
    #[test]
    fn permit_exposes_generation_and_start() {
        let p = Permit {
            generation: 7,
            started: Duration::from_secs(3),
        };
        assert_eq!(p.generation(), 7);
        assert_eq!(p.started(), Duration::from_secs(3));
    }

    // EN: one line per variant, so a typo in any name is caught.
    // PT: uma linha por variante, então um erro de digitação em qualquer
    // nome é pego.
    #[test]
    fn reason_name_is_stable() {
        assert_eq!(Reason::FailureRate(60.0).name(), "FailureRate");
        assert_eq!(Reason::SlowCallRate(60.0).name(), "SlowCallRate");
        assert_eq!(Reason::WaitElapsed.name(), "WaitElapsed");
        assert_eq!(Reason::ProbesHealthy.name(), "ProbesHealthy");
        assert_eq!(Reason::ProbesUnhealthy.name(), "ProbesUnhealthy");
    }
}
