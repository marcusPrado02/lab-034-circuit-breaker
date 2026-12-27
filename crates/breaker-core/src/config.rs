use std::fmt;
use std::time::Duration;

// EN: upper bound on window / bucket. Aggregating the window walks every
// bucket, so this caps the cost of each call.
// PT: limite superior de window / bucket. Agregar a janela percorre todos os
// baldes, então isto limita o custo de cada chamada.
const MAX_BUCKETS: usize = 1024;

/// Breaker configuration.
///
/// EN — Rates are percentages in (0, 100]. The sliding window has length
/// `window` and is split into buckets of width `bucket`; `window` must be a
/// whole number of buckets. A `Config` is only trusted after `validate`
/// returns `Ok`, so the rest of the core can rely on these rules.
///
/// PT — As taxas são porcentagens em (0, 100]. A janela deslizante tem
/// comprimento `window` e é dividida em baldes de largura `bucket`; `window`
/// precisa ser um número inteiro de baldes. Um `Config` só é confiável depois
/// que `validate` devolve `Ok`, então o resto do núcleo pode contar com essas
/// regras.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// EN: failure rate (%) at or above which the breaker opens.
    /// PT: taxa de falha (%) a partir da qual o breaker abre.
    pub failure_rate_threshold: f64,
    /// EN: slow call rate (%) at or above which the breaker opens.
    /// PT: taxa de chamadas lentas (%) a partir da qual o breaker abre.
    pub slow_call_rate_threshold: f64,
    /// EN: a call that takes at least this long counts as slow.
    /// PT: uma chamada que demora pelo menos isto conta como lenta.
    pub slow_call_duration: Duration,
    /// EN: calls needed in the window before any rate is evaluated.
    /// PT: chamadas necessárias na janela antes de qualquer taxa ser avaliada.
    pub minimum_calls: u32,
    /// EN: length of the sliding window.
    /// PT: comprimento da janela deslizante.
    pub window: Duration,
    /// EN: width of each bucket in the window.
    /// PT: largura de cada balde da janela.
    pub bucket: Duration,
    /// EN: how long the breaker stays open before trying half-open.
    /// PT: quanto tempo o breaker fica aberto antes de tentar half-open.
    pub wait_in_open: Duration,
    /// EN: probe calls admitted while half-open.
    /// PT: chamadas de sondagem admitidas em half-open.
    pub permitted_in_half_open: u32,
}

// EN: the rate, call and wait values match Resilience4j's defaults: open at
// 50% failures, slowness alone only trips at 100%, wait 60 s, probe with 10
// calls. The window differs: here it is time-based, 10 s in 1 s buckets.
// PT: os valores de taxa, chamadas e espera são os padrões do Resilience4j:
// abre com 50% de falhas, lentidão sozinha só dispara em 100%, espera 60 s e
// sonda com 10 chamadas. A janela é diferente: aqui é por tempo, 10 s em
// baldes de 1 s.
impl Default for Config {
    fn default() -> Self {
        Self {
            failure_rate_threshold: 50.0,
            slow_call_rate_threshold: 100.0,
            slow_call_duration: Duration::from_secs(60),
            minimum_calls: 100,
            window: Duration::from_secs(10),
            bucket: Duration::from_secs(1),
            wait_in_open: Duration::from_secs(60),
            permitted_in_half_open: 10,
        }
    }
}

/// Why a `Config` was rejected.
///
/// EN — The message is a `&'static str` that names the field and the rule,
/// so building the error never allocates and the text can be tested.
///
/// PT — A mensagem é um `&'static str` que nomeia o campo e a regra, então
/// criar o erro nunca aloca e o texto pode ser testado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigError(pub &'static str);

// EN: Display is the human-facing text; Debug (derived) is for developers.
// It also gives `to_string()` for free through `ToString`.
// PT: Display é o texto para pessoas; Debug (derivado) é para quem programa.
// Ele também dá `to_string()` de graça via `ToString`.
impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid breaker config: {}", self.0)
    }
}

// EN: `Error` requires `Debug + Display`; with both in place the body is
// empty, and `ConfigError` works with `?` and `Box<dyn Error>`.
// PT: `Error` exige `Debug + Display`; com os dois prontos o corpo fica
// vazio, e `ConfigError` funciona com `?` e `Box<dyn Error>`.
impl std::error::Error for ConfigError {}

impl Config {
    /// Checks every rule and returns the first one broken.
    ///
    /// EN — The checks run in an order where each one may rely on the ones
    /// before it: `bucket` is known to be positive before anything divides
    /// by it.
    ///
    /// PT — As checagens rodam numa ordem em que cada uma pode contar com as
    /// anteriores: sabe-se que `bucket` é positivo antes de qualquer divisão
    /// por ele.
    pub fn validate(&self) -> Result<(), ConfigError> {
        // EN: written as "is inside", not "is not outside". Every comparison
        // with NaN is false, so this form rejects NaN; the negated form
        // `!(x <= 0.0 || x > 100.0)` would accept it.
        // PT: escrito como "está dentro", não "não está fora". Toda
        // comparação com NaN é falsa, então esta forma recusa NaN; a forma
        // negada `!(x <= 0.0 || x > 100.0)` aceitaria.
        fn rate_ok(x: f64) -> bool {
            x > 0.0 && x <= 100.0
        }

        if !rate_ok(self.failure_rate_threshold) {
            return Err(ConfigError("failure_rate_threshold must be in (0, 100]"));
        }
        if !rate_ok(self.slow_call_rate_threshold) {
            return Err(ConfigError("slow_call_rate_threshold must be in (0, 100]"));
        }
        if self.slow_call_duration.is_zero() {
            return Err(ConfigError("slow_call_duration must be positive"));
        }
        // EN: with 0, the rate would be evaluated over zero calls (0/0).
        // PT: com 0, a taxa seria avaliada sobre zero chamadas (0/0).
        if self.minimum_calls == 0 {
            return Err(ConfigError("minimum_calls must be at least 1"));
        }
        // Checked before buckets(), which divides by the bucket width.
        // PT: checado antes de buckets(), que divide pela largura do balde.
        if self.bucket.is_zero() {
            return Err(ConfigError("bucket must be positive"));
        }
        if self.window < self.bucket {
            return Err(ConfigError("window must be at least one bucket"));
        }
        // EN: compared in nanoseconds so no precision is lost; a partial
        // bucket would not map cleanly to any epoch of the ring.
        // PT: comparado em nanossegundos para não perder precisão; um balde
        // parcial não mapearia direito para nenhuma época do anel.
        if self.window.as_nanos() % self.bucket.as_nanos() != 0 {
            return Err(ConfigError("window must be a whole number of buckets"));
        }
        if self.buckets() > MAX_BUCKETS {
            return Err(ConfigError("window / bucket must not exceed 1024"));
        }
        if self.wait_in_open.is_zero() {
            return Err(ConfigError("wait_in_open must be positive"));
        }
        // EN: with 0 slots, half-open would never admit a probe and never
        // leave that state.
        // PT: com 0 vagas, half-open nunca admitiria sonda e nunca sairia
        // desse estado.
        if self.permitted_in_half_open == 0 {
            return Err(ConfigError("permitted_in_half_open must be at least 1"));
        }
        Ok(())
    }

    /// Number of buckets in the window.
    ///
    /// EN — Returns 0 for a zero bucket instead of panicking, so it is safe
    /// to call even on a `Config` that was never validated.
    ///
    /// PT — Devolve 0 para balde zero em vez de entrar em pânico, então é
    /// seguro chamar mesmo num `Config` que nunca foi validado.
    pub fn buckets(&self) -> usize {
        if self.bucket.is_zero() {
            return 0;
        }
        (self.window.as_nanos() / self.bucket.as_nanos()) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // EN: a named change to apply on top of `Config::default()`. A plain
    // `fn` pointer is enough because the closures capture nothing.
    // PT: uma mudança com nome aplicada sobre `Config::default()`. Um
    // ponteiro `fn` simples basta porque as closures não capturam nada.
    type Mutation = (&'static str, fn(&mut Config));

    // EN: the defaults must pass their own rules.
    // PT: os padrões precisam passar nas próprias regras.
    #[test]
    fn default_is_valid() {
        assert_eq!(Config::default().validate(), Ok(()));
    }

    // EN: negative table. Each case breaks exactly one rule on an otherwise
    // valid config, so a pass proves that specific rule is enforced.
    // PT: tabela negativa. Cada caso quebra exatamente uma regra num config
    // que fora isso é válido, então passar prova que aquela regra é cobrada.
    #[test]
    fn validate_rejects_each_bad_field() {
        let cases: Vec<Mutation> = vec![
            ("failure_rate_threshold zero", |c| {
                c.failure_rate_threshold = 0.0
            }),
            ("failure_rate_threshold above 100", |c| {
                c.failure_rate_threshold = 100.1
            }),
            ("failure_rate_threshold NaN", |c| {
                c.failure_rate_threshold = f64::NAN
            }),
            ("slow_call_rate_threshold negative", |c| {
                c.slow_call_rate_threshold = -1.0
            }),
            ("slow_call_rate_threshold NaN", |c| {
                c.slow_call_rate_threshold = f64::NAN
            }),
            ("slow_call_duration zero", |c| {
                c.slow_call_duration = Duration::ZERO
            }),
            ("minimum_calls zero", |c| c.minimum_calls = 0),
            ("bucket zero", |c| c.bucket = Duration::ZERO),
            ("window shorter than bucket", |c| {
                c.window = Duration::from_millis(500);
                c.bucket = Duration::from_secs(1);
            }),
            ("window not a whole number of buckets", |c| {
                c.window = Duration::from_millis(2500);
                c.bucket = Duration::from_secs(1);
            }),
            ("too many buckets", |c| {
                c.window = Duration::from_secs(2000);
                c.bucket = Duration::from_secs(1);
            }),
            ("wait_in_open zero", |c| c.wait_in_open = Duration::ZERO),
            ("permitted_in_half_open zero", |c| {
                c.permitted_in_half_open = 0
            }),
        ];

        for (name, mutate) in cases {
            let mut cfg = Config::default();
            mutate(&mut cfg);
            assert!(cfg.validate().is_err(), "{name}: expected Err, got Ok");
        }
    }

    // EN: the edges that must still be accepted. Without this table, an
    // off-by-one (`<` instead of `<=`) would pass the negative one unnoticed.
    // PT: as bordas que ainda precisam ser aceitas. Sem esta tabela, um erro
    // de um (`<` no lugar de `<=`) passaria despercebido pela negativa.
    #[test]
    fn validate_accepts_boundaries() {
        let cases: Vec<Mutation> = vec![
            ("threshold exactly 100", |c| {
                c.failure_rate_threshold = 100.0
            }),
            ("window equal to bucket", |c| {
                c.window = Duration::from_secs(1);
                c.bucket = Duration::from_secs(1);
            }),
            ("exactly 1024 buckets", |c| {
                c.window = Duration::from_millis(1024);
                c.bucket = Duration::from_millis(1);
            }),
            ("one probe", |c| c.permitted_in_half_open = 1),
        ];

        for (name, mutate) in cases {
            let mut cfg = Config::default();
            mutate(&mut cfg);
            assert_eq!(cfg.validate(), Ok(()), "{name}");
        }
    }

    // EN: the message must say which field failed; "invalid config" alone
    // would leave the caller guessing.
    // PT: a mensagem precisa dizer qual campo falhou; só "config inválido"
    // deixaria quem chamou adivinhando.
    #[test]
    fn error_message_names_the_field() {
        let cfg = Config {
            minimum_calls: 0,
            ..Config::default()
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.to_string().contains("minimum_calls"), "got: {err}");
    }

    // EN: 10 s / 500 ms = 20 buckets.
    // PT: 10 s / 500 ms = 20 baldes.
    #[test]
    fn buckets_divides_window() {
        let cfg = Config {
            window: Duration::from_secs(10),
            bucket: Duration::from_millis(500),
            ..Config::default()
        };
        assert_eq!(cfg.buckets(), 20);
    }
}
