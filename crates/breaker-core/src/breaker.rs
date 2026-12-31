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

    /// Asks to make a call at `now`.
    ///
    /// EN — Half-open is entered lazily: there is no timer, and the first
    /// caller at or after the deadline triggers the transition and is
    /// admitted as the first probe. While open, the caller gets
    /// `retry_after` so it can decide whether to wait or fall back.
    ///
    /// PT — O half-open começa de forma preguiçosa: não há timer, e o
    /// primeiro chamador no prazo ou depois dele dispara a transição e é
    /// admitido como primeira sonda. Enquanto open, o chamador recebe
    /// `retry_after` para decidir se espera ou usa um plano B.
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
        let mut transition = None;
        // EN: no `&` on purpose. `until` is a Copy `Duration`, so the
        // pattern copies it and does not borrow `self.state`; that is what
        // lets `self.enter(...)` take `&mut self` two lines below.
        // PT: sem `&` de propósito. `until` é um `Duration` Copy, então o
        // padrão o copia e não empresta `self.state`; é isso que deixa o
        // `self.enter(...)` pegar `&mut self` duas linhas abaixo.
        if let State::Open { until } = self.state {
            // EN: strict `<`: at exactly `until` the wait is over.
            // PT: `<` estrito: exatamente em `until` a espera acabou.
            if now < until {
                self.rejected += 1;
                return (
                    Err(Rejected::Open {
                        retry_after: until - now,
                    }),
                    None,
                );
            }
            // EN: the generation goes up here, so this caller's permit
            // already belongs to the half-open phase.
            // PT: a geração sobe aqui, então a permissão deste chamador já
            // pertence à fase half-open.
            transition = Some(self.enter(Phase::HalfOpen, now, Reason::WaitElapsed));
        }

        match &mut self.state {
            State::Closed => {}
            State::HalfOpen { admitted, .. } => {
                // EN: check and increment in ONE `&mut` call: this is the
                // atomic admission that keeps a thundering herd off a
                // recovering downstream, so the shell must call it under a
                // single lock. Reading `self.cfg` and writing `self.rejected`
                // compile here because the borrow is of the `state` field
                // only, and the borrow checker tracks fields separately.
                // PT: checar e incrementar numa ÚNICA chamada `&mut`: é a
                // admissão atômica que segura a manada longe de um serviço
                // que está se recuperando, então a casca precisa chamar isto
                // sob um único lock. Ler `self.cfg` e escrever
                // `self.rejected` compila aqui porque o empréstimo é só do
                // campo `state`, e o borrow checker rastreia campos
                // separadamente.
                if *admitted >= self.cfg.permitted_in_half_open {
                    self.rejected += 1;
                    return (Err(Rejected::HalfOpenFull), transition);
                }
                *admitted += 1;
            }
            State::Open { .. } => unreachable!("open was resolved above"),
        }

        (Ok(self.permit(now)), transition)
    }

    /// Hands back a permit whose call never completed; in async Rust, a
    /// dropped future. Records nothing; only frees a half-open slot.
    ///
    /// EN — Taking `Permit` by value consumes it: after this call it cannot
    /// be used again, which is the "exactly once" rule enforced by the type.
    /// A cancel is not a failure: it is the caller giving up (closed tab,
    /// upstream deadline, a `select!` branch lost), not evidence about the
    /// downstream. Counting it would let an impatient client open the
    /// circuit in front of a healthy service.
    ///
    /// PT — Receber `Permit` por valor o consome: depois desta chamada ele
    /// não pode ser usado de novo, que é a regra "exatamente uma vez"
    /// garantida pelo tipo. Cancelar não é falha: é quem chama desistindo
    /// (aba fechada, deadline de cima, um ramo de `select!` perdido), não
    /// evidência sobre o serviço de baixo. Contar isso deixaria um cliente
    /// impaciente abrir o circuito na frente de um serviço saudável.
    pub fn on_cancel(&mut self, permit: Permit) {
        // EN: a stale permit's slot belonged to a phase that is gone; freeing
        // it now would hand an extra slot to the current half-open.
        // PT: a vaga de uma permissão vencida era de uma fase que já acabou;
        // liberá-la agora daria uma vaga a mais ao half-open atual.
        if permit.generation != self.generation {
            return;
        }
        // EN: closed has no slots to free, and open issues no permits of its
        // own generation, so only half-open has work to do.
        // PT: closed não tem vagas para liberar, e open não emite permissões
        // da própria geração, então só o half-open tem trabalho.
        if let State::HalfOpen { admitted, probes } = &mut self.state {
            // EN: checked only in debug builds; it catches a broken shell
            // that cancels a permit it already reported.
            // PT: checado só em build de debug; pega uma casca quebrada que
            // cancela uma permissão cujo resultado já foi informado.
            debug_assert!(
                *admitted > probes.total,
                "cancel without an in-flight probe"
            );
            *admitted -= 1;
        }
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

    /// Reports how an admitted call ended, at `now`.
    ///
    /// EN — Slowness is measured here, from the permit's own `started`, not
    /// by the caller: the breaker decides what "slow" means. `>=` makes a
    /// call that takes exactly `slow_call_duration` count as slow. A call can
    /// be failed and slow at the same time; both are recorded.
    ///
    /// PT — A lentidão é medida aqui, a partir do `started` da própria
    /// permissão, e não pelo chamador: quem decide o que é "lento" é o
    /// breaker. O `>=` faz uma chamada que dura exatamente
    /// `slow_call_duration` contar como lenta. Uma chamada pode ser falha e
    /// lenta ao mesmo tempo; as duas coisas são registradas.
    pub fn on_result(
        &mut self,
        permit: Permit,
        outcome: Outcome,
        now: Duration,
    ) -> Option<Transition> {
        // EN: admitted under a previous phase. Its result says nothing about
        // the downstream as the CURRENT phase sees it: a slow success from
        // closed must not count as a half-open probe.
        // PT: admitida numa fase anterior. O resultado não diz nada sobre o
        // serviço de baixo do ponto de vista da fase ATUAL: um sucesso lento
        // do closed não pode contar como sonda do half-open.
        if permit.generation != self.generation {
            return None;
        }
        let slow = now.saturating_sub(permit.started) >= self.cfg.slow_call_duration;
        let failed = outcome == Outcome::Failure;

        match &mut self.state {
            State::Closed => {
                self.window.record(now, failed, slow);
                self.evaluate_closed(now)
            }
            // EN: probes have their own counter. Mixing them into the closed
            // window would let a few probes dilute or inflate the rate the
            // next closed phase starts from. The decision waits for all N
            // to complete (`probes.total`, not `admitted`): deciding on
            // admission would judge while probes are still in flight.
            // PT: as sondas têm contador próprio. Misturá-las na janela do
            // closed deixaria poucas sondas diluírem ou inflarem a taxa de
            // onde a próxima fase closed parte. A decisão espera as N
            // terminarem (`probes.total`, não `admitted`): decidir na
            // admissão julgaria com sondas ainda em voo.
            State::HalfOpen { probes, .. } => {
                probes.record(failed, slow);
                if probes.total < self.cfg.permitted_in_half_open {
                    return None;
                }
                // EN: copying (`Counts` is Copy) ends the use of `probes`,
                // so the `&mut self.state` borrow is released before
                // `self.enter` takes `&mut self`.
                // PT: copiar (`Counts` é Copy) encerra o uso de `probes`,
                // então o empréstimo de `&mut self.state` é liberado antes
                // de `self.enter` pegar `&mut self`.
                let p = *probes;
                let unhealthy = p.failure_rate() >= self.cfg.failure_rate_threshold
                    || p.slow_rate() >= self.cfg.slow_call_rate_threshold;
                Some(if unhealthy {
                    self.enter(Phase::Open, now, Reason::ProbesUnhealthy)
                } else {
                    self.enter(Phase::Closed, now, Reason::ProbesHealthy)
                })
            }
            // EN: open never issues permits of its own generation, so a
            // result arriving here belongs to an older phase.
            // PT: open nunca emite permissões da própria geração, então um
            // resultado que chega aqui pertence a uma fase anterior.
            State::Open { .. } => None,
        }
    }

    /// Opens the circuit if the window holds enough calls and a rate crossed
    /// its threshold.
    ///
    /// EN — Below `minimum_calls` there is no decision at all: three failures
    /// right after a deploy are a cold start, not evidence. Failure is checked
    /// before slowness, so it names the reason when both cross; the rate that
    /// crossed travels in the `Reason` for observers.
    ///
    /// PT — Abaixo de `minimum_calls` não há decisão nenhuma: três falhas logo
    /// depois de um deploy são aquecimento, não evidência. A falha é checada
    /// antes da lentidão, então ela dá o motivo quando as duas cruzam; a taxa
    /// que cruzou vai no `Reason` para quem observa.
    fn evaluate_closed(&mut self, now: Duration) -> Option<Transition> {
        let c = self.window.counts(now);
        if c.total < self.cfg.minimum_calls {
            return None;
        }
        if c.failure_rate() >= self.cfg.failure_rate_threshold {
            return Some(self.enter(Phase::Open, now, Reason::FailureRate(c.failure_rate())));
        }
        if c.slow_rate() >= self.cfg.slow_call_rate_threshold {
            return Some(self.enter(Phase::Open, now, Reason::SlowCallRate(c.slow_rate())));
        }
        None
    }

    /// The only place a phase changes.
    ///
    /// EN — Three things must happen together on every transition: the
    /// generation goes up, so permits from the previous phase become stale;
    /// `since` is stamped; and the window is cleared when closing. Writing
    /// `self.state = ...` anywhere else would one day forget the generation.
    /// The returned `Transition` carries the NEW generation.
    ///
    /// PT — Três coisas precisam acontecer juntas a cada transição: a geração
    /// sobe, para as permissões da fase anterior ficarem velhas; `since` é
    /// carimbado; e a janela é zerada ao fechar. Escrever `self.state = ...`
    /// em qualquer outro lugar um dia esqueceria a geração. A `Transition`
    /// devolvida leva a geração NOVA.
    fn enter(&mut self, to: Phase, now: Duration, reason: Reason) -> Transition {
        let from = self.phase();
        self.state = match to {
            Phase::Closed => {
                // EN: a recovered downstream starts clean; old failures must
                // not reopen it on the next call.
                // PT: um downstream recuperado recomeça limpo; falhas antigas
                // não podem reabri-lo na próxima chamada.
                self.window.reset();
                State::Closed
            }
            Phase::Open => State::Open {
                until: now + self.cfg.wait_in_open,
            },
            Phase::HalfOpen => State::HalfOpen {
                admitted: 0,
                probes: Counts::default(),
            },
        };
        self.generation += 1;
        self.since = now;
        Transition {
            from,
            to,
            at: now,
            generation: self.generation,
            reason,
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

    /// Runs one complete call: admitted at `at`, finished `took` later.
    /// Returns (transition on acquire, transition on result).
    pub(crate) fn call(
        b: &mut Breaker,
        at: u64,
        took: u64,
        outcome: Outcome,
    ) -> (Option<Transition>, Option<Transition>) {
        let (res, on_acquire) = b.try_acquire(ms(at));
        let permit = res.unwrap_or_else(|r| panic!("call at {at}ms rejected: {r:?}"));
        let on_result = b.on_result(permit, outcome, ms(at + took));
        (on_acquire, on_result)
    }

    // EN: one-letter outcomes keep the call tables readable.
    // PT: resultados de uma letra deixam as tabelas de chamadas legíveis.
    use Outcome::{Failure as F, Success as S};

    #[test]
    // EN: 3 of 3 failed is 100 %, but 3 < minimum_calls, so no decision.
    // PT: 3 de 3 falharam é 100 %, mas 3 < minimum_calls, então não decide.
    fn below_minimum_calls_never_opens() {
        let mut b = Breaker::new(cfg()).unwrap();
        for i in 0..3 {
            assert_eq!(call(&mut b, i * 100, 10, F).1, None, "call {i}");
        }
        assert_eq!(b.phase(), Phase::Closed);
    }

    #[test]
    fn opens_when_failure_rate_reaches_threshold() {
        let mut b = Breaker::new(cfg()).unwrap();
        call(&mut b, 0, 10, S);
        call(&mut b, 100, 10, S);
        call(&mut b, 200, 10, F);
        // EN: 2 of 4 = 50 %, and the threshold is inclusive.
        // PT: 2 de 4 = 50 %, e o limiar é inclusivo.
        let (_, tr) = call(&mut b, 300, 10, F);

        assert_eq!(
            tr,
            Some(Transition {
                from: Phase::Closed,
                to: Phase::Open,
                at: ms(310),
                generation: 1,
                reason: Reason::FailureRate(50.0),
            })
        );
        assert_eq!(b.phase(), Phase::Open);
    }

    #[test]
    fn stays_closed_below_threshold() {
        let mut b = Breaker::new(cfg()).unwrap();
        for (i, o) in [S, S, S, F].into_iter().enumerate() {
            // EN: 1 of 4 = 25 %.
            // PT: 1 de 4 = 25 %.
            call(&mut b, i as u64 * 100, 10, o);
        }
        assert_eq!(b.phase(), Phase::Closed);
    }

    #[test]
    fn opens_on_slow_calls_even_when_all_succeed() {
        let mut b = Breaker::new(cfg()).unwrap();
        call(&mut b, 0, 10, S);
        call(&mut b, 100, 10, S);
        // EN: exactly slow_call_duration counts as slow (>=).
        // PT: exatamente slow_call_duration conta como lenta (>=).
        call(&mut b, 200, 1000, S);
        let (_, tr) = call(&mut b, 300, 1500, S);

        let tr = tr.expect("must open on slow rate");
        assert_eq!(tr.reason, Reason::SlowCallRate(50.0));
        // EN: the transition happens when the result arrives (300 + 1500),
        // not when the call was admitted.
        // PT: a transição acontece quando o resultado chega (300 + 1500), e
        // não quando a chamada foi admitida.
        assert_eq!(tr.at, ms(1800));
    }

    #[test]
    fn failure_rate_wins_when_both_cross() {
        let mut b = Breaker::new(cfg()).unwrap();
        for i in 0..4 {
            // EN: every call is failed AND slow; failure must win.
            // PT: toda chamada é falha E lenta; a falha precisa ganhar.
            let (_, tr) = call(&mut b, i * 100, 2000, F);
            if i == 3 {
                assert_eq!(tr.unwrap().reason, Reason::FailureRate(100.0));
            }
        }
    }

    /// EN: drives a fresh breaker to Open at t = 310 ms (until = 5310 ms).
    /// PT: leva um breaker novo a Open em t = 310 ms (until = 5310 ms).
    pub(crate) fn opened() -> Breaker {
        let mut b = Breaker::new(cfg()).unwrap();
        for i in 0..4 {
            call(&mut b, i * 100, 10, F);
        }
        assert_eq!(b.phase(), Phase::Open);
        b
    }

    #[test]
    fn open_rejects_with_time_left() {
        let mut b = opened();
        let (res, tr) = b.try_acquire(ms(2310));
        assert_eq!(
            res,
            Err(Rejected::Open {
                retry_after: ms(3000)
            })
        );
        assert_eq!(tr, None);
        assert_eq!(b.snapshot(ms(2310)).rejected, 1);
        assert_eq!(b.snapshot(ms(2310)).retry_after, Some(ms(3000)));
    }

    #[test]
    // EN: the smallest step Duration can express pins the boundary at `<`.
    // PT: o menor passo que Duration expressa fixa a borda no `<`.
    fn open_still_rejects_one_nanosecond_before_deadline() {
        let mut b = opened();
        let just_before = ms(5310) - Duration::from_nanos(1);
        assert!(matches!(
            b.try_acquire(just_before).0,
            Err(Rejected::Open { .. })
        ));
    }

    #[test]
    fn first_acquire_after_deadline_moves_to_half_open_and_is_admitted() {
        let mut b = opened();
        let (res, tr) = b.try_acquire(ms(5310));

        assert_eq!(
            tr,
            Some(Transition {
                from: Phase::Open,
                to: Phase::HalfOpen,
                at: ms(5310),
                generation: 2,
                reason: Reason::WaitElapsed,
            })
        );
        // EN: generation 2: 0 closed, 1 open, 2 half-open.
        // PT: geração 2: 0 closed, 1 open, 2 half-open.
        let permit = res.expect("the probe that triggered half-open is admitted");
        assert_eq!(permit.generation(), 2);
        assert_eq!(b.phase(), Phase::HalfOpen);
        b.on_cancel(permit);
    }

    /// Opened breaker, moved to half-open by an acquire at 5310ms.
    /// Returns the breaker and the first probe permit.
    ///
    /// PT: breaker aberto, levado a half-open por um acquire em 5310ms.
    /// Devolve o breaker e a permissão da primeira sonda.
    pub(crate) fn half_open() -> (Breaker, Permit) {
        let mut b = opened();
        let (res, _) = b.try_acquire(ms(5310));
        (b, res.unwrap())
    }

    #[test]
    fn half_open_admits_exactly_n_probes() {
        let (mut b, p1) = half_open();
        let (res, _) = b.try_acquire(ms(5320));
        let p2 = res.expect("second probe fits");
        // EN: N = 2 and both slots are taken, so the third is refused.
        // PT: N = 2 e as duas vagas estão ocupadas, então a terceira é recusada.
        let (res, _) = b.try_acquire(ms(5330));
        assert_eq!(res, Err(Rejected::HalfOpenFull));
        assert_eq!(b.snapshot(ms(5330)).half_open_in_flight, 2);
        assert_eq!(
            b.snapshot(ms(5330)).rejected,
            1,
            "HalfOpenFull counts as a rejection"
        );
        b.on_cancel(p1);
        b.on_cancel(p2);
    }

    #[test]
    fn healthy_probes_close_and_reset_the_window() {
        let (mut b, p1) = half_open();
        let p2 = b.try_acquire(ms(5320)).0.unwrap();

        assert_eq!(
            b.on_result(p1, S, ms(5400)),
            None,
            "decides only after all N complete"
        );
        // EN: the 4 failures that opened the circuit (epoch 0) are still
        // inside the 10s window at 5400ms. A probe must not be added to them.
        // PT: as 4 falhas que abriram o circuito (época 0) ainda estão na
        // janela de 10s em 5400ms. Uma sonda não pode ser somada a elas.
        assert_eq!(
            b.snapshot(ms(5400)).window,
            Counts {
                total: 4,
                failed: 4,
                slow: 0
            }
        );
        let tr = b.on_result(p2, S, ms(5410)).expect("second probe decides");

        assert_eq!(
            (tr.from, tr.to, tr.reason),
            (Phase::HalfOpen, Phase::Closed, Reason::ProbesHealthy)
        );
        assert_eq!(b.snapshot(ms(5410)).window, Counts::default());
    }

    #[test]
    fn unhealthy_probes_reopen() {
        let (mut b, p1) = half_open();
        let p2 = b.try_acquire(ms(5320)).0.unwrap();

        assert_eq!(b.on_result(p1, F, ms(5400)), None);
        // EN: 1 of 2 failed = 50%, and `>=` 50% reopens.
        // PT: 1 de 2 falhou = 50%, e `>=` 50% reabre.
        let tr = b.on_result(p2, S, ms(5410)).unwrap();

        assert_eq!((tr.to, tr.reason), (Phase::Open, Reason::ProbesUnhealthy));
        // EN: a fresh full wait, counted from the reopening.
        // PT: uma espera inteira nova, contada a partir da reabertura.
        assert_eq!(b.snapshot(ms(5410)).retry_after, Some(ms(5000)));
    }

    #[test]
    fn slow_probes_reopen() {
        let (mut b, p1) = half_open();
        let p2 = b.try_acquire(ms(5320)).0.unwrap();
        // EN: started at 5310, took exactly 1000ms: slow. Results may come
        // back out of order; only the permit's own `started` matters.
        // PT: começou em 5310, levou exatamente 1000ms: lenta. Os resultados
        // podem voltar fora de ordem; só o `started` da permissão importa.
        b.on_result(p1, S, ms(6310));
        let tr = b.on_result(p2, S, ms(5400)).unwrap();
        assert_eq!(tr.to, Phase::Open);
    }

    #[test]
    fn closing_starts_from_a_clean_window() {
        let (mut b, p1) = half_open();
        let p2 = b.try_acquire(ms(5320)).0.unwrap();

        b.on_result(p1, S, ms(5400));
        b.on_result(p2, S, ms(5410));
        // EN: the 4 failures that opened the circuit are still inside a 10s
        // window at t = 6s. Only the reset in `enter(Closed)` keeps them from
        // reopening it: the next 3 failures alone are below minimum_calls.
        // PT: as 4 falhas que abriram o circuito ainda estão numa janela de
        // 10s em t = 6s. Só o reset no `enter(Closed)` impede que elas o
        // reabram: as 3 falhas seguintes sozinhas ficam abaixo de
        // minimum_calls.
        for i in 0..3 {
            call(&mut b, 6000 + i * 10, 5, F);
        }
        assert_eq!(b.phase(), Phase::Closed);
    }

    #[test]
    fn stale_result_from_closed_is_not_a_probe() {
        let mut b = Breaker::new(cfg()).unwrap();
        // EN: a slow call admitted while closed, still in flight...
        // PT: uma chamada lenta admitida no closed, ainda em voo...
        let old = b.try_acquire(ms(0)).0.unwrap();

        for i in 0..4 {
            call(&mut b, 100 + i * 10, 5, F);
        }
        // EN: ...while four quick failures open it at 135; half-open at 5135.
        // PT: ...enquanto quatro falhas rápidas o abrem em 135; half-open em 5135.
        let p1 = b.try_acquire(ms(5135)).0.unwrap();
        assert_eq!(b.phase(), Phase::HalfOpen);

        // EN: the old success arrives now and must NOT count as a probe;
        // in-flight stays 1 (p1 only). Only real probes decide below.
        // PT: o sucesso velho chega agora e NÃO pode contar como sonda; em
        // voo continua 1 (só p1). Só as sondas de verdade decidem abaixo.
        assert_eq!(b.on_result(old, S, ms(5200)), None);
        assert_eq!(b.snapshot(ms(5200)).half_open_in_flight, 1);

        let p2 = b.try_acquire(ms(5210)).0.expect("one slot still free");
        b.on_result(p1, F, ms(5300));
        let tr = b.on_result(p2, F, ms(5310)).unwrap();
        assert_eq!(tr.to, Phase::Open);
    }

    #[test]
    fn stale_result_never_touches_the_closed_window() {
        let (mut b, p1) = half_open();
        let p2 = b.try_acquire(ms(5320)).0.unwrap();
        let stale = Permit {
            generation: 0,
            started: ms(0),
        };
        b.on_result(p1, S, ms(5400));
        // EN: closed again, generation 3; a generation-0 failure must not
        // land in the fresh window.
        // PT: closed de novo, geração 3; uma falha da geração 0 não pode cair
        // na janela nova.
        b.on_result(p2, S, ms(5410));
        assert_eq!(b.on_result(stale, F, ms(5500)), None);
        assert_eq!(b.snapshot(ms(5500)).window.total, 0);
    }

    #[test]
    fn cancelled_probe_frees_its_slot() {
        let (mut b, p1) = half_open();
        let p2 = b.try_acquire(ms(5320)).0.unwrap();
        assert_eq!(b.try_acquire(ms(5330)).0, Err(Rejected::HalfOpenFull));

        // EN: the caller gave up (timeout, client disconnected).
        // PT: quem chamou desistiu (timeout, cliente desconectou).
        b.on_cancel(p1);

        let p3 = b.try_acquire(ms(5340)).0.expect("slot was released");
        assert_eq!(b.snapshot(ms(5340)).half_open_in_flight, 2);
        b.on_cancel(p2);
        b.on_cancel(p3);
    }

    #[test]
    fn cancel_records_nothing() {
        let (mut b, p1) = half_open();
        b.on_cancel(p1);
        // EN: still half-open with zero in flight: a cancel neither decides
        // nor counts as a probe.
        // PT: continua half-open com zero em voo: cancelar não decide nem
        // conta como sonda.
        let s = b.snapshot(ms(5400));
        assert_eq!((s.phase, s.half_open_in_flight), (Phase::HalfOpen, 0));
    }

    #[test]
    fn stale_cancel_is_ignored() {
        let (mut b, p1) = half_open();
        let p2 = b.try_acquire(ms(5320)).0.unwrap();
        let stale = Permit {
            generation: 0,
            started: ms(0),
        };
        // EN: without the generation check this would free a slot it never
        // took, leaving 1 in flight and room for a third probe.
        // PT: sem a checagem de geração isto liberaria uma vaga que nunca
        // ocupou, deixando 1 em voo e espaço para uma terceira sonda.
        b.on_cancel(stale);
        assert_eq!(b.snapshot(ms(5330)).half_open_in_flight, 2);
        b.on_cancel(p1);
        b.on_cancel(p2);
    }

    /// One sequential call in the scenario: admitted at `at`, or rejected.
    ///
    /// EN — `on_acquire` and `on_result` are the phase each call is
    /// expected to move the breaker to, so the table reads like the design
    /// prose: "this call opens it", "this call starts probing".
    ///
    /// PT — `on_acquire` e `on_result` são a fase para onde cada chamada
    /// deve levar o breaker, então a tabela se lê como o texto do design:
    /// "esta chamada abre", "esta chamada começa a sondar".
    struct Step {
        at: u64,
        took: u64,
        outcome: Outcome,
        admitted: bool,
        on_acquire: Option<Phase>,
        on_result: Option<Phase>,
    }

    // EN: an admitted call that takes 50ms, well under the slow threshold.
    // PT: uma chamada admitida que leva 50ms, bem abaixo do limiar de lenta.
    const fn ok(
        at: u64,
        outcome: Outcome,
        on_acquire: Option<Phase>,
        on_result: Option<Phase>,
    ) -> Step {
        Step {
            at,
            took: 50,
            outcome,
            admitted: true,
            on_acquire,
            on_result,
        }
    }

    // EN: a call expected to be refused; outcome and duration are unused.
    // PT: uma chamada que deve ser recusada; resultado e duração não são usados.
    const fn rejected(at: u64) -> Step {
        Step {
            at,
            took: 0,
            outcome: Outcome::Success,
            admitted: false,
            on_acquire: None,
            on_result: None,
        }
    }

    #[test]
    fn full_cycle_with_literal_clock() {
        use Phase::{Closed, HalfOpen, Open};
        let steps = [
            ok(0, S, None, None),
            ok(100, S, None, None),
            ok(200, F, None, None),
            ok(300, F, None, Some(Open)), // 2/4 = 50% at 350 → until 5350
            rejected(1_000),
            // EN: 5349 and 5350 side by side pin the strict `<` boundary.
            // PT: 5349 e 5350 lado a lado fixam a fronteira do `<` estrito.
            rejected(5_349),
            ok(5_350, F, Some(HalfOpen), None), // probe 1 of 2
            ok(5_500, S, None, Some(Open)),     // 1/2 failed = 50% → until 10550
            rejected(6_000),
            ok(10_550, S, Some(HalfOpen), None),
            ok(10_700, S, None, Some(Closed)), // 0/2 failed → closed, window reset
            ok(11_000, F, None, None),         // 1 call: below minimum
        ];

        let mut b = Breaker::new(cfg()).unwrap();
        for (i, s) in steps.iter().enumerate() {
            let (res, tr) = b.try_acquire(ms(s.at));
            assert_eq!(
                tr.map(|t| t.to),
                s.on_acquire,
                "step {i}: transition on acquire"
            );
            match res {
                Ok(permit) => {
                    assert!(s.admitted, "step {i}: admitted but expected rejection");
                    let tr = b.on_result(permit, s.outcome, ms(s.at + s.took));
                    assert_eq!(
                        tr.map(|t| t.to),
                        s.on_result,
                        "step {i}: transition on result"
                    );
                }
                Err(r) => assert!(!s.admitted, "step {i}: rejected with {r:?}"),
            }
        }

        // EN: `since` is when the last closed began: the result at
        // 10700 + 50. It does not move on later calls.
        // PT: `since` é quando o último closed começou: o resultado em
        // 10700 + 50. Não muda com as chamadas seguintes.
        let snap = b.snapshot(ms(11_050));
        assert_eq!(snap.phase, Closed);
        assert_eq!(snap.generation, 5); // open, half, open, half, closed
        assert_eq!(snap.rejected, 3);
        assert_eq!(
            snap.window,
            Counts {
                total: 1,
                failed: 1,
                slow: 0
            }
        );
        assert_eq!(snap.since, ms(10_750));
    }

    // EN: 20k random steps of acquire / result / cancel, out of order, with
    // three properties checked after every step. The model is the test's
    // own `in_flight` list: in half-open, the probes it still holds from
    // the current generation must equal what the breaker reports.
    // PT: 20 mil passos aleatórios de acquire / result / cancel, fora de
    // ordem, com três propriedades checadas depois de cada passo. O modelo é
    // a própria lista `in_flight` do teste: em half-open, as sondas da
    // geração atual que ela ainda guarda precisam bater com o que o breaker
    // informa.
    #[test]
    fn invariants_hold_under_random_interleavings() {
        use crate::testutil::{XorShift, seed};
        let seed = seed("BREAKER_SEED", 0x0034);
        let mut rng = XorShift(seed);

        let mut b = Breaker::new(Config {
            permitted_in_half_open: 3,
            ..cfg()
        })
        .unwrap();
        let mut in_flight: Vec<Permit> = Vec::new();
        let mut now = Duration::ZERO;
        let mut last_generation = 0;

        for step in 0..20_000 {
            now += ms(rng.below(200));
            match rng.below(10) {
                0..=3 => {
                    if let (Ok(p), _) = b.try_acquire(now) {
                        in_flight.push(p);
                    }
                }
                4..=7 if !in_flight.is_empty() => {
                    let i = rng.below(in_flight.len() as u64) as usize;
                    let p = in_flight.swap_remove(i);
                    let outcome = if rng.below(3) == 0 { F } else { S };
                    let _ = b.on_result(p, outcome, now);
                }
                8 if !in_flight.is_empty() => {
                    let i = rng.below(in_flight.len() as u64) as usize;
                    b.on_cancel(in_flight.swap_remove(i));
                }
                _ => (),
            }
            let s = b.snapshot(now);
            let ctx = format!("step {step}, rerun with BREAKER_SEED={seed}");
            assert!(
                s.generation >= last_generation,
                "generation went back: {ctx}"
            );
            last_generation = s.generation;
            assert!(
                s.half_open_in_flight <= 3,
                "more than N probes in flight: {ctx}"
            );
            if s.phase == Phase::HalfOpen {
                let current = in_flight
                    .iter()
                    .filter(|p| p.generation() == s.generation)
                    .count();
                assert_eq!(
                    current as u32, s.half_open_in_flight,
                    "probe accounting drifted: {ctx}"
                );
            }
        }

        for p in in_flight {
            b.on_cancel(p);
        }
    }

    // EN: the same log applied to two fresh breakers must give the same
    // history, every return value and snapshot included. Trivial today (no
    // HashMap, clock or thread in the core); it turns red the day someone
    // adds one, which is what lets a replicated state machine agree.
    // PT: o mesmo log aplicado a dois breakers novos precisa dar a mesma
    // história, incluindo cada retorno e cada snapshot. Trivial hoje (sem
    // HashMap, relógio nem thread no núcleo); fica vermelho no dia em que
    // alguém acrescentar um, e é isso que deixa uma máquina de estados
    // replicada concordar.
    #[test]
    fn same_log_same_history() {
        use crate::testutil::XorShift;

        // EN: `Debug` strings are a cheap way to compare everything, with no
        // `PartialEq` needed on `Result<Permit, _>`.
        // PT: strings de `Debug` são um jeito barato de comparar tudo, sem
        // precisar de `PartialEq` em `Result<Permit, _>`.
        fn run(seed: u64) -> Vec<String> {
            let mut rng = XorShift(seed);
            let mut b = Breaker::new(cfg()).unwrap();
            let mut in_flight = Vec::new();
            let mut now = Duration::ZERO;
            let mut log = Vec::new();
            for _ in 0..5_000 {
                now += ms(rng.below(150));
                if rng.below(2) == 0 {
                    let (res, tr) = b.try_acquire(now);
                    log.push(format!("{res:?} {tr:?}"));
                    if let Ok(p) = res {
                        in_flight.push(p);
                    }
                } else if let Some(p) = in_flight.pop() {
                    let outcome = if rng.below(2) == 0 { F } else { S };
                    log.push(format!("{:?}", b.on_result(p, outcome, now)));
                }
                log.push(format!("{:?}", b.snapshot(now)));
            }
            for p in in_flight {
                b.on_cancel(p);
            }
            log
        }

        assert_eq!(run(7), run(7));
    }
}
