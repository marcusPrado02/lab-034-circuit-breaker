use std::time::Duration;

/// Call tallies over some span of time.
///
/// EN — A call can be both failed and slow: "did it answer correctly?" and
/// "did it answer in time?" are separate questions with separate thresholds.
/// A downstream that hangs 30 s and then returns an error must still push
/// the slow rate up, or the slowness trigger would never protect the pool.
///
/// PT — Uma chamada pode ser falha e lenta ao mesmo tempo: "respondeu
/// certo?" e "respondeu a tempo?" são perguntas separadas, com limiares
/// separados. Um serviço que trava 30 s e depois devolve erro ainda precisa
/// subir a taxa de lentidão, senão o gatilho de lentidão nunca protegeria o
/// pool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub total: u32,
    pub failed: u32,
    pub slow: u32,
}

impl Counts {
    /// Tallies one completed call.
    ///
    /// EN — Saturating additions: a window holding four billion calls is
    /// absurd, but a panic inside the breaker (u32 overflow in debug builds)
    /// would be worse than a counter pinned at its maximum.
    ///
    /// PT — Somas saturadas: uma janela com quatro bilhões de chamadas é
    /// absurda, mas um panic dentro do breaker (estouro de u32 em build de
    /// debug) seria pior que um contador travado no máximo.
    pub fn record(&mut self, failed: bool, slow: bool) {
        self.total = self.total.saturating_add(1);
        if failed {
            self.failed = self.failed.saturating_add(1);
        }
        if slow {
            self.slow = self.slow.saturating_add(1);
        }
    }

    /// EN: percentage of failed calls among those observed; 0 when empty.
    /// PT: porcentagem de chamadas com falha entre as observadas; 0 se vazio.
    pub fn failure_rate(&self) -> f64 {
        percent(self.failed, self.total)
    }

    /// EN: percentage of slow calls among those observed; 0 when empty.
    /// PT: porcentagem de chamadas lentas entre as observadas; 0 se vazio.
    pub fn slow_rate(&self) -> f64 {
        percent(self.slow, self.total)
    }

    // EN: merges another tally into this one; used to sum the buckets of the
    // window. Crate-private: callers only read Counts, they never build sums.
    // PT: junta outra contagem a esta; usado para somar os baldes da janela.
    // Privado ao crate: quem usa só lê Counts, nunca monta somas.
    pub(crate) fn add(&mut self, other: Counts) {
        self.total = self.total.saturating_add(other.total);
        self.failed = self.failed.saturating_add(other.failed);
        self.slow = self.slow.saturating_add(other.slow);
    }
}

/// Percentage of `part` in `total`, from 0 to 100.
///
/// EN — Divides by what was observed, never by the window capacity: with
/// 4 calls, 3 failed, in a ring of 20, dividing by 20 gives 15% and the
/// breaker would not open at a real 75%. 0/0 is 0 by convention; the state
/// machine never asks with fewer than `minimum_calls` (≥ 1) anyway.
/// `f64::from` instead of `as` because it only compiles for lossless
/// conversions.
///
/// PT — Divide pelo que foi observado, nunca pela capacidade da janela: com
/// 4 chamadas, 3 falhas, num anel de 20, dividir por 20 dá 15% e o breaker
/// não abriria com 75% reais. 0/0 é 0 por convenção; de qualquer forma a
/// máquina de estados nunca pergunta com menos de `minimum_calls` (≥ 1).
/// `f64::from` em vez de `as` porque só compila para conversões sem perda.
fn percent(part: u32, total: u32) -> f64 {
    if total == 0 {
        return 0.0;
    }
    f64::from(part) * 100.0 / f64::from(total)
}

/// One slice of time in the ring.
///
/// EN — The slot index says WHERE the counts live; `epoch` says WHEN they
/// are from. That is how a slot reused one lap later is told apart from the
/// current one, like the tag of a cache line. Without it, the slot would
/// add up every lap since boot and the window would become "since forever".
///
/// PT — O índice do slot diz ONDE as contagens moram; `epoch` diz DE QUANDO
/// elas são. É assim que um slot reaproveitado uma volta depois é
/// distinguido do atual, como a tag de uma linha de cache. Sem isso, o slot
/// somaria todas as voltas desde o início e a janela viraria "desde sempre".
#[derive(Debug, Clone, Copy, Default)]
struct Bucket {
    epoch: u64,
    counts: Counts,
}

/// Time-based sliding window: a ring of fixed-width buckets.
///
/// EN — Memory is `n` buckets forever, whatever the traffic. Old buckets are
/// never cleaned by a timer: they are reset when a later lap writes into
/// the same slot (lazy expiry), so the core needs no clock and no thread.
///
/// PT — A memória é `n` baldes para sempre, qualquer que seja o tráfego.
/// Baldes velhos nunca são limpos por timer: são zerados quando uma volta
/// posterior escreve no mesmo slot (expiração preguiçosa), então o núcleo
/// não precisa de relógio nem de thread.
#[derive(Debug, Clone)]
pub(crate) struct Window {
    width: Duration,
    buckets: Vec<Bucket>,
}

impl Window {
    /// EN: `width` is one bucket and `n` buckets make the window. Both come
    /// from a validated `Config`, so breaking them is a programming error and
    /// panics instead of returning a `Result`.
    /// PT: `width` é um balde e `n` baldes formam a janela. Os dois vêm de um
    /// `Config` validado, então violá-los é erro de programação e causa panic
    /// em vez de devolver um `Result`.
    pub(crate) fn new(width: Duration, n: usize) -> Self {
        assert!(
            !width.is_zero() && n > 0,
            "window needs a positive bucket width and at least one bucket"
        );
        Self {
            width,
            buckets: vec![Bucket::default(); n],
        }
    }

    // EN: which slice `now` falls in: floor(now / width). Integer
    // nanoseconds, so 1.9 s with 1 s buckets is epoch 1, not 2.
    // PT: em qual fatia `now` cai: piso(now / width). Nanossegundos inteiros,
    // então 1,9 s com baldes de 1 s é a época 1, não 2.
    fn epoch(&self, now: Duration) -> u64 {
        (now.as_nanos() / self.width.as_nanos()) as u64
    }

    // EN: where that epoch lives in the ring; epochs e and e + n share a slot.
    // PT: onde essa época mora no anel; as épocas e e e + n dividem um slot.
    fn slot(&self, epoch: u64) -> usize {
        (epoch % self.buckets.len() as u64) as usize
    }

    /// EN: tallies one completed call at `now`.
    /// PT: contabiliza uma chamada concluída em `now`.
    pub(crate) fn record(&mut self, now: Duration, failed: bool, slow: bool) {
        let epoch = self.epoch(now);
        let slot = self.slot(epoch);
        let bucket = &mut self.buckets[slot];

        // EN: a later lap already owns this slot. Overwriting it would erase
        // newer data with an older event, so the late event is dropped.
        // Without this check the old call would be ADDED to the newer epoch.
        // PT: uma volta posterior já ocupa este slot. Sobrescrever apagaria
        // dados novos com um evento velho, então o evento atrasado é
        // descartado. Sem esta checagem a chamada velha seria SOMADA à época
        // mais nova.
        if bucket.epoch > epoch {
            return;
        }
        // EN: leftover from a previous lap: this is where lazy expiry happens.
        // PT: sobra de uma volta anterior: é aqui que acontece a expiração
        // preguiçosa.
        if bucket.epoch < epoch {
            *bucket = Bucket {
                epoch,
                counts: Counts::default(),
            };
        }
        bucket.counts.record(failed, slow);
    }

    /// Sum of the buckets among the last `n` epochs ending at `now`.
    ///
    /// EN — Stale buckets are skipped, not cleared: that is lazy expiry. The
    /// loop always walks the whole ring, a fixed O(n) cost however long the
    /// silence was, and after 5 minutes without traffic it returns zero
    /// without a single write.
    ///
    /// PT — Baldes velhos são pulados, não limpos: isso é expiração
    /// preguiçosa. O laço sempre percorre o anel inteiro, um custo fixo O(n)
    /// não importa quanto durou o silêncio, e depois de 5 minutos sem
    /// tráfego devolve zero sem uma única escrita.
    pub(crate) fn counts(&self, now: Duration) -> Counts {
        let current = self.epoch(now);
        let n = self.buckets.len() as u64;
        let mut sum = Counts::default();

        for b in &self.buckets {
            // EN: `b.epoch <= current` guards the u64 subtraction (it would
            // underflow) and skips buckets written "in the future" relative
            // to this query. `< n`, not `<= n`: with `<=` the window would
            // hold n + 1 buckets.
            // PT: `b.epoch <= current` protege a subtração de u64 (ela daria
            // underflow) e pula baldes gravados "no futuro" em relação a esta
            // consulta. `< n`, não `<= n`: com `<=` a janela teria n + 1
            // baldes.
            if b.epoch <= current && current - b.epoch < n {
                sum.add(b.counts);
            }
        }
        sum
    }

    /// EN: forgets every call. Used when the breaker goes back to Closed, so
    /// the failures that opened it do not count against the fresh start.
    /// PT: esquece todas as chamadas. Usado quando o breaker volta a Closed,
    /// para as falhas que o abriram não contarem contra o recomeço.
    pub(crate) fn reset(&mut self) {
        self.buckets.fill(Bucket::default());
    }

    // EN: test-only view of one slot, as (epoch, counts).
    // PT: visão de um slot só para testes, como (época, contagens).
    #[cfg(test)]
    fn buckets_at(&self, slot: usize) -> (u64, Counts) {
        let b = self.buckets[slot];
        (b.epoch, b.counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // EN: fractional seconds read better than from_millis in these tests.
    // PT: segundos fracionários ficam mais legíveis que from_millis aqui.
    fn secs(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    // EN: 1.5 s and 1.9 s are both epoch 1, so both land in slot 1.
    // PT: 1,5 s e 1,9 s são ambos da época 1, então caem no slot 1.
    #[test]
    fn record_lands_in_epoch_slot() {
        let mut w = Window::new(Duration::from_secs(1), 10);
        w.record(secs(1.5), true, false);
        w.record(secs(1.9), false, false);

        assert_eq!(
            w.buckets_at(1),
            (
                1,
                Counts {
                    total: 2,
                    failed: 1,
                    slow: 0
                }
            )
        );
    }

    // EN: epoch 11 maps to the same slot as epoch 1, one lap later; the old
    // counts must be replaced, not added to.
    // PT: a época 11 cai no mesmo slot que a época 1, uma volta depois; as
    // contagens antigas precisam ser trocadas, não somadas.
    #[test]
    fn record_resets_bucket_from_previous_lap() {
        let mut w = Window::new(Duration::from_secs(1), 10);
        w.record(secs(1.5), true, false);
        w.record(secs(11.5), false, true);

        assert_eq!(
            w.buckets_at(1),
            (
                11,
                Counts {
                    total: 1,
                    failed: 0,
                    slow: 1
                }
            )
        );
    }

    // EN: a late write for epoch 1 after epoch 11 must not touch the slot.
    // Removing the `bucket.epoch > epoch` check makes this fail with
    // total: 2, failed: 1: the old call gets counted in epoch 11.
    // PT: uma escrita atrasada da época 1 depois da época 11 não pode mexer
    // no slot. Tirar a checagem `bucket.epoch > epoch` faz isto falhar com
    // total: 2, failed: 1: a chamada velha é contada na época 11.
    #[test]
    fn record_from_the_past_never_overwrites_newer_data() {
        let mut w = Window::new(Duration::from_secs(1), 10);
        w.record(secs(11.5), false, false);
        w.record(secs(1.5), true, false);

        assert_eq!(
            w.buckets_at(1),
            (
                11,
                Counts {
                    total: 1,
                    failed: 0,
                    slow: 0,
                }
            )
        );
    }

    // EN: epochs 0, 5 and 9 recorded. At t=9.9 all three are inside; at
    // t=10.0 epoch 0 is out (10 - 0 = 10, not < 10); at t=15.0 epoch 5 is
    // out too (15 - 5 = 10). Changing `< n` to `<= n` fails the t=10.0 check
    // with total: 3.
    // PT: épocas 0, 5 e 9 gravadas. Em t=9,9 as três estão dentro; em t=10,0
    // a época 0 sai (10 - 0 = 10, não < 10); em t=15,0 a época 5 também sai
    // (15 - 5 = 10). Trocar `< n` por `<= n` faz a checagem de t=10,0 falhar
    // com total: 3.
    #[test]
    fn counts_sums_only_buckets_inside_the_window() {
        let mut w = Window::new(Duration::from_secs(1), 10);
        w.record(secs(0.5), true, false);
        w.record(secs(5.5), false, false);
        w.record(secs(9.5), true, true);

        assert_eq!(
            w.counts(secs(9.9)),
            Counts {
                total: 3,
                failed: 2,
                slow: 1
            }
        );
        assert_eq!(
            w.counts(secs(10.0)),
            Counts {
                total: 2,
                failed: 1,
                slow: 1
            }
        );
        assert_eq!(
            w.counts(secs(15.0)),
            Counts {
                total: 1,
                failed: 1,
                slow: 1
            }
        );
    }

    // EN: a full ring, then 5 minutes of silence: at t=305 every epoch is at
    // most 9, and 305 - 9 = 296 >= 10, so nothing is summed. No cleanup ran.
    // PT: um anel cheio, depois 5 minutos de silêncio: em t=305 toda época é
    // no máximo 9, e 305 - 9 = 296 >= 10, então nada é somado. Nenhuma
    // limpeza rodou.
    #[test]
    fn long_silence_expires_everything_without_cleanup() {
        let mut w = Window::new(Duration::from_secs(1), 10);
        for i in 0..10 {
            w.record(secs(f64::from(i) + 0.5), true, false);
        }
        assert_eq!(w.counts(secs(9.9)).total, 10);
        assert_eq!(w.counts(secs(305.0)), Counts::default());
    }

    // EN: after reset, even a query inside the same epoch sees nothing.
    // PT: depois do reset, até uma consulta na mesma época não vê nada.
    #[test]
    fn reset_empties_the_window() {
        let mut w = Window::new(Duration::from_secs(1), 10);
        w.record(secs(3.0), true, false);
        w.reset();
        assert_eq!(w.counts(secs(3.5)), Counts::default());
    }

    // EN: an empty tally must not divide by zero.
    // PT: uma contagem vazia não pode dividir por zero.
    #[test]
    fn empty_counts_have_zero_rates() {
        let c = Counts::default();
        assert_eq!(c.failure_rate(), 0.0);
        assert_eq!(c.slow_rate(), 0.0);
    }

    // EN: the four combinations of (failed, slow), one each. The call that is
    // both counts in both fields, so each rate is 2/4 = 50%.
    // PT: as quatro combinações de (falha, lenta), uma de cada. A chamada que
    // é as duas conta nos dois campos, então cada taxa é 2/4 = 50%.
    #[test]
    fn rates_divide_by_observed_total() {
        let mut c = Counts::default();
        c.record(true, false);
        c.record(true, true);
        c.record(false, true);
        c.record(false, false);
        assert_eq!(
            c,
            Counts {
                total: 4,
                failed: 2,
                slow: 2
            }
        );
        assert_eq!(c.failure_rate(), 50.0);
        assert_eq!(c.slow_rate(), 50.0);
    }

    // EN: each field is summed with its own counterpart, never crossed.
    // PT: cada campo é somado com o seu correspondente, nunca cruzado.
    #[test]
    fn add_sums_field_by_field() {
        let mut a = Counts {
            total: 3,
            failed: 1,
            slow: 0,
        };
        a.add(Counts {
            total: 2,
            failed: 2,
            slow: 1,
        });
        assert_eq!(
            a,
            Counts {
                total: 5,
                failed: 3,
                slow: 1
            }
        );
    }

    /// Deliberately dumb model of the SAME specification as `Window`.
    ///
    /// EN — Keeps every event and filters by epoch on every query: correct
    /// by inspection, and useless in production (memory grows forever). It
    /// filters by epoch, not by "now - t < window": the ring implements "the
    /// last n epochs", and a millisecond-based oracle would disagree with it
    /// at almost every instant, tempting a "fix" that breaks the ring.
    ///
    /// PT — Guarda todo evento e filtra por época a cada consulta: correto
    /// por inspeção, e inútil em produção (a memória cresce para sempre).
    /// Filtra por época, não por "now - t < janela": o anel implementa "as
    /// últimas n épocas", e um oráculo em milissegundos discordaria dele em
    /// quase todo instante, tentando a um "conserto" que estraga o anel.
    struct Naive {
        width: Duration,
        n: u64,
        events: Vec<(Duration, bool, bool)>,
    }

    impl Naive {
        fn record(&mut self, at: Duration, failed: bool, slow: bool) {
            self.events.push((at, failed, slow));
        }

        fn counts(&self, now: Duration) -> Counts {
            let epoch = |t: Duration| (t.as_nanos() / self.width.as_nanos()) as u64;
            let current = epoch(now);
            let mut c = Counts::default();
            for &(at, failed, slow) in &self.events {
                let e = epoch(at);
                if e <= current && current - e < self.n {
                    c.record(failed, slow);
                }
            }
            c
        }
    }

    /// EN: xorshift64: tiny, deterministic and dependency-free. The same seed
    /// always yields the same sequence, so any failure can be replayed.
    /// PT: xorshift64: pequeno, determinístico e sem dependências. A mesma
    /// seed sempre gera a mesma sequência, então qualquer falha pode ser
    /// reproduzida.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        // EN: a number in 0..bound. The modulo bias is irrelevant for a test.
        // PT: um número em 0..bound. O viés do módulo não importa num teste.
        fn below(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }
    }

    // EN: the M1 gate. 10 000 random steps, about 70% records and 30%
    // queries, comparing the ring with the naive model after every query.
    // 250 ms x 8 buckets keeps laps frequent. WINDOW_SEED overrides the seed;
    // the failure message prints it so a red run can be replayed. Planting
    // `if false` in place of the lap reset makes it diverge within a few
    // steps.
    // PT: o portão do M1. 10 000 passos aleatórios, cerca de 70% gravações e
    // 30% consultas, comparando o anel com o modelo ingênuo a cada consulta.
    // 250 ms x 8 baldes deixa as voltas frequentes. WINDOW_SEED troca a seed;
    // a mensagem de falha a imprime para uma execução vermelha poder ser
    // repetida. Plantar `if false` no lugar da zeragem por volta faz o teste
    // divergir em poucos passos.
    #[test]
    fn ring_matches_naive_reference() {
        let seed: u64 = std::env::var("WINDOW_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0x2026_1015);
        let mut rng = XorShift(seed);

        let width = Duration::from_millis(250);
        let n = 8;
        let mut ring = Window::new(width, n);
        let mut naive = Naive {
            width,
            n: n as u64,
            events: Vec::new(),
        };
        let mut now = Duration::ZERO;

        for step in 0..10_000 {
            // Time moves forward by 0..=600ms: sometimes within a bucket,
            // sometimes skipping several, sometimes lapping the ring.
            // PT: o tempo avança 0..=600 ms: às vezes dentro de um balde, às
            // vezes pulando vários, às vezes dando a volta no anel.
            now += Duration::from_millis(rng.below(601));

            if rng.below(10) < 7 {
                let failed = rng.below(2) == 0;
                let slow = rng.below(4) == 0;
                ring.record(now, failed, slow);
                naive.record(now, failed, slow);
            } else {
                let got = ring.counts(now);
                let want = naive.counts(now);
                assert_eq!(
                    got, want,
                    "diverged at step {step}, now = {now:?}; rerun with WINDOW_SEED={seed}"
                );
            }
        }
    }
}
