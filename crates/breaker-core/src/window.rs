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

#[cfg(test)]
mod tests {
    use super::*;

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
}
