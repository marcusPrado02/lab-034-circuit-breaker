//! Test-only helpers shared by unit tests across modules.
//!
//! EN — Compiled only under `cfg(test)`, so none of this reaches the
//! published crate and it adds no dependency.
//!
//! PT — Compilado só sob `cfg(test)`, então nada disto chega ao crate
//! publicado e não acrescenta dependência.

/// xorshift64: tiny, deterministic, and dependency-free.
///
/// EN — Not good randomness, and it does not need to be: what matters is
/// that one seed always replays the same sequence, so any failure can be
/// reproduced exactly. The seed must not be 0, or every output is 0.
///
/// PT — Não é um bom aleatório, e não precisa ser: o que importa é que uma
/// seed sempre repete a mesma sequência, então qualquer falha pode ser
/// reproduzida exatamente. A seed não pode ser 0, senão toda saída é 0.
pub(crate) struct XorShift(pub(crate) u64);

impl XorShift {
    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// EN: value in `0..bound`. The modulo bias is irrelevant for tests.
    /// PT: valor em `0..bound`. O viés do módulo não importa para testes.
    pub(crate) fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

/// Seed from `var` if set, else `default`. Printed by callers on failure.
///
/// PT: seed lida de `var` se existir, senão `default`. Quem chama a imprime
/// na falha, para o teste poder ser repetido com a mesma seed.
pub(crate) fn seed(var: &str, default: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}
