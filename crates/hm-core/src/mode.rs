//! Determinism modes (docs/DETERMINISM.md).

/// Which libm produces the transcendental results, and so which reference the
/// run hash is comparable with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    /// System libm (glibc on the reference platform): bit-identical to the
    /// EPANET oracle.
    #[default]
    D0,
    /// Pinned software libm: identical across platforms and WASM, not to EPANET.
    Portable,
}

impl Mode {
    /// Name used in dump headers and on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Mode::D0 => "D0",
            Mode::Portable => "portable",
        }
    }

    /// Parse a name produced by [`Mode::name`].
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "D0" | "d0" => Some(Mode::D0),
            "portable" => Some(Mode::Portable),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for m in [Mode::D0, Mode::Portable] {
            assert_eq!(Mode::parse(m.name()), Some(m));
        }
        assert_eq!(Mode::parse("fast"), None);
    }
}
