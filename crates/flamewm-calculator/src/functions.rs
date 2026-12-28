//! Named constants and single-argument functions. Trigonometry uses radians, `ln` is the natural
//! logarithm and `log` is base 10.

use crate::error::{CalcError, finite};

/// The value of a named constant. The name must already be lower-case.
pub(crate) fn constant(name: &str) -> Option<f64> {
    match name {
        "pi" => Some(std::f64::consts::PI),
        "e" => Some(std::f64::consts::E),
        _ => None,
    }
}

/// A single-argument function. The name must already be lower-case when passed to
/// [`Function::from_name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Function {
    Sqrt,
    Abs,
    Sin,
    Cos,
    Tan,
    Ln,
    Log10,
    Exp,
    Floor,
    Ceil,
    Round,
}

impl Function {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "sqrt" => Self::Sqrt,
            "abs" => Self::Abs,
            "sin" => Self::Sin,
            "cos" => Self::Cos,
            "tan" => Self::Tan,
            "ln" => Self::Ln,
            "log" => Self::Log10,
            "exp" => Self::Exp,
            "floor" => Self::Floor,
            "ceil" => Self::Ceil,
            "round" => Self::Round,
            _ => return None,
        })
    }

    /// Applies the function. Arguments outside the real domain are errors, not NaN.
    pub(crate) fn apply(self, x: f64) -> Result<f64, CalcError> {
        let value = match self {
            Self::Sqrt if x < 0.0 => return Err(CalcError::Domain { function: "sqrt" }),
            Self::Sqrt => x.sqrt(),
            Self::Abs => x.abs(),
            Self::Sin => x.sin(),
            Self::Cos => x.cos(),
            Self::Tan => x.tan(),
            Self::Ln if x <= 0.0 => return Err(CalcError::Domain { function: "ln" }),
            Self::Ln => x.ln(),
            Self::Log10 if x <= 0.0 => return Err(CalcError::Domain { function: "log" }),
            Self::Log10 => x.log10(),
            Self::Exp => x.exp(),
            Self::Floor => x.floor(),
            Self::Ceil => x.ceil(),
            Self::Round => x.round(),
        };
        finite(value)
    }
}
