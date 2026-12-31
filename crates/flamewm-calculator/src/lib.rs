//! Expression evaluator for the `FlameWM` calculator. Pure: no windowing, no I/O, no dependencies.
//!
//! Values are `f64`. Number literals take an optional fraction and exponent (`1.5`, `2e-7`), so
//! `format_number` output reads back. The grammar takes `+ - * / ^`, the postfix percent `%` (which
//! divides by 100, so `50%` is `0.5`), parentheses, unary `+` and `-`, the constants `pi` and `e`,
//! and the single-argument functions `sqrt`, `abs`, `sin`, `cos`, `tan` (radians), `ln` (natural
//! log), `log` (base 10), `exp`, `floor`, `ceil` and `round`. Names are case-insensitive. Operands
//! placed side by side multiply, so `2pi` and `2(3)` are products. Precedence and associativity are
//! documented on the parser module.
//!
//! Every result must be finite: overflow, domain errors and division by zero are errors, never
//! `inf` or `NaN`. Input is bounded by [`MAX_INPUT_CHARS`] and by a nesting depth limit, so no
//! input can exhaust the stack.

mod display;
mod error;
mod functions;
mod lexer;
mod parser;
#[cfg(test)]
mod tests;

pub use display::format_number;
pub use error::CalcError;

/// The longest expression accepted, in characters. Longer input is rejected before it is
/// tokenised.
pub const MAX_INPUT_CHARS: usize = 256;

/// Evaluates one expression.
///
/// Returns the finite value, or the first error found. The input is not modified.
pub fn evaluate(input: &str) -> Result<f64, CalcError> {
    if input.chars().count() > MAX_INPUT_CHARS {
        return Err(CalcError::TooLong {
            max: MAX_INPUT_CHARS,
        });
    }
    let tokens = lexer::tokenize(input)?;
    parser::evaluate_tokens(&tokens)
}

#[cfg(test)]
mod bench_calculator;
