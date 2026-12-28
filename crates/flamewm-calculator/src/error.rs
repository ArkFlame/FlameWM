//! Errors from [`evaluate`](crate::evaluate). Positions are byte offsets into the input.

use std::fmt;

/// Why an expression could not be evaluated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalcError {
    /// The input holds no expression, only whitespace or nothing.
    Empty,
    /// The input is longer than `max` characters.
    TooLong { max: usize },
    /// Parentheses and unary signs nest deeper than `max` levels.
    TooDeep { max: usize },
    /// A character the grammar does not use.
    UnexpectedChar { position: usize, character: char },
    /// A number literal the number parser rejects.
    InvalidNumber { position: usize },
    /// The input ends where an operand or `)` is required.
    UnexpectedEnd,
    /// A token the grammar does not allow at this point, such as a stray `)` or two operands in
    /// a row.
    UnexpectedToken { position: usize },
    /// A `(` with no matching `)`. `position` is the `(`.
    UnclosedParenthesis { position: usize },
    /// A name that is neither a constant nor a function applied to `(`.
    UnknownName { position: usize, name: String },
    /// Division by zero (a percent of zero counts), or zero raised to a negative power.
    DivisionByZero,
    /// A function applied outside its domain, such as `sqrt(-1)`.
    Domain { function: &'static str },
    /// The result, or an intermediate value, is too large for a finite `f64`.
    Overflow,
    /// The result is not a real number, such as a negative base raised to a fractional power.
    Undefined,
}

impl fmt::Display for CalcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("enter an expression"),
            Self::TooLong { max } => write!(f, "expression is longer than {max} characters"),
            Self::TooDeep { max } => write!(f, "expression nests deeper than {max} levels"),
            Self::UnexpectedChar { character, .. } => {
                write!(f, "unexpected character '{character}'")
            }
            Self::InvalidNumber { .. } => f.write_str("invalid number"),
            Self::UnexpectedEnd => f.write_str("expression is incomplete"),
            Self::UnexpectedToken { .. } => f.write_str("unexpected token"),
            Self::UnclosedParenthesis { .. } => f.write_str("missing ')'"),
            Self::UnknownName { name, .. } => write!(f, "unknown name '{name}'"),
            Self::DivisionByZero => f.write_str("division by zero"),
            Self::Domain { function } => write!(f, "{function} is undefined for this value"),
            Self::Overflow => f.write_str("result is too large"),
            Self::Undefined => f.write_str("result is undefined"),
        }
    }
}

impl std::error::Error for CalcError {}

/// Passes a finite value through and maps NaN or infinity to the matching error.
///
/// Every operation runs its result through here, so no later step sees a non-finite operand.
pub(crate) fn finite(value: f64) -> Result<f64, CalcError> {
    if value.is_finite() {
        Ok(value)
    } else if value.is_nan() {
        Err(CalcError::Undefined)
    } else {
        Err(CalcError::Overflow)
    }
}
