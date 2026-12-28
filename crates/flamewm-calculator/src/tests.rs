use crate::parser::MAX_DEPTH;
use crate::{CalcError, MAX_INPUT_CHARS, evaluate, format_number};

fn value(input: &str) -> f64 {
    evaluate(input).unwrap_or_else(|error| panic!("{input:?} should evaluate: {error}"))
}

fn assert_close(input: &str, expected: f64) {
    let actual = value(input);
    assert!(
        (actual - expected).abs() < 1e-12,
        "{input:?}: {actual} is not {expected}"
    );
}

#[test]
fn multiplication_binds_tighter_than_addition() {
    assert_eq!(evaluate("2+3*4"), Ok(14.0));
    assert_eq!(evaluate("2*3+4*5"), Ok(26.0));
}

#[test]
fn parentheses_group() {
    assert_eq!(evaluate("(2+3)*4"), Ok(20.0));
    assert_eq!(evaluate("((7))"), Ok(7.0));
}

#[test]
fn subtraction_and_division_are_left_associative() {
    assert_eq!(evaluate("10-4-3"), Ok(3.0));
    assert_eq!(evaluate("100/10/5"), Ok(2.0));
    assert_eq!(evaluate("2-3-4"), Ok(-5.0));
}

#[test]
fn percent_divides_its_operand_by_one_hundred() {
    assert_eq!(evaluate("50%"), Ok(0.5));
    assert_eq!(evaluate("200%*3"), Ok(6.0));
    assert_eq!(evaluate("-50%"), Ok(-0.5));
    assert_close("50%%", 0.005);
    assert_close("sqrt(16)%", 0.04);
    assert_close("(1+1)%", 0.02);
    assert_close("2^50%", 2f64.sqrt());
    // The percent binds to its operand: `200*10%` is `200*0.1`.
    assert_close("200*10%", 20.0);
    // `5%(2)` is `(5%)*(2)`.
    assert_close("5%(2)", 0.1);
}

#[test]
fn percent_is_not_a_remainder_and_needs_an_operand() {
    // `7%4` is `7%` (0.07) followed by `4`: two operands in a row.
    assert_eq!(
        evaluate("7%4"),
        Err(CalcError::UnexpectedToken { position: 2 })
    );
    assert_eq!(
        evaluate("%5"),
        Err(CalcError::UnexpectedToken { position: 0 })
    );
}

#[test]
fn juxtaposed_operands_multiply() {
    assert_close("2pi", 2.0 * std::f64::consts::PI);
    assert_eq!(evaluate("2(3)"), Ok(6.0));
    assert_eq!(evaluate("(2)(3)"), Ok(6.0));
    assert_eq!(evaluate("(1+2)3"), Ok(9.0));
    assert_eq!(evaluate("2(3)4"), Ok(24.0));
    assert_eq!(evaluate("2sqrt(4)"), Ok(4.0));
    assert_eq!(evaluate("sqrt(4)3"), Ok(6.0));
    // The power applies to the juxtaposed `(3)` alone: 2*(3^2).
    assert_eq!(evaluate("2(3)^2"), Ok(18.0));
    // The percent applies to the juxtaposed `pi` alone: 2*(pi/100).
    assert_close("2pi%", 2.0 * std::f64::consts::PI / 100.0);
    // A number after `)` multiplies, and its percent binds to it: 2*(3/100).
    assert_close("(2)3%", 0.06);
    assert_eq!(evaluate("-(2)(3)"), Ok(-6.0));
    assert_close("2 pi", 2.0 * std::f64::consts::PI);
    assert_close("pi e", std::f64::consts::PI * std::f64::consts::E);
    assert_close("2e", 2.0 * std::f64::consts::E);
    assert_close("-2pi", -2.0 * std::f64::consts::PI);
    // A `(` after a constant multiplies, rather than calling it.
    assert_close("pi(2)", 2.0 * std::f64::consts::PI);
    assert_close("e(2)", 2.0 * std::f64::consts::E);
}

#[test]
fn juxtaposition_binds_tighter_than_multiplication_and_division() {
    // `1/2pi` is `1/(2*pi)`, and `2*3pi` is `2*(3*pi)`.
    assert_close("1/2pi", 1.0 / (2.0 * std::f64::consts::PI));
    assert_close("2*3pi", 6.0 * std::f64::consts::PI);
    // A power binds tighter than a juxtaposed operand: `2pi^2` is `2*(pi^2)`.
    assert_close("2pi^2", 2.0 * std::f64::consts::PI * std::f64::consts::PI);
    // `2^3pi` is `(2^3)*pi`.
    assert_close("2^3pi", 8.0 * std::f64::consts::PI);
}

#[test]
fn two_number_literals_do_not_multiply() {
    assert_eq!(
        evaluate("2 3"),
        Err(CalcError::UnexpectedToken { position: 2 })
    );
    assert_eq!(
        evaluate("1 2 3"),
        Err(CalcError::UnexpectedToken { position: 2 })
    );
    // A percent is not a `)` or a name, so the number after it does not multiply.
    assert_eq!(
        evaluate("2%3"),
        Err(CalcError::UnexpectedToken { position: 2 })
    );
}

#[test]
fn power_is_right_associative() {
    assert_eq!(evaluate("2^3^2"), Ok(512.0));
}

#[test]
fn power_binds_tighter_than_a_unary_minus_on_its_left() {
    assert_eq!(evaluate("-2^2"), Ok(-4.0));
    assert_eq!(evaluate("(-2)^2"), Ok(4.0));
    assert_eq!(evaluate("-2^-2"), Ok(-0.25));
}

#[test]
fn power_takes_a_signed_exponent() {
    assert_eq!(evaluate("2^-1"), Ok(0.5));
    assert_eq!(evaluate("2*3^2"), Ok(18.0));
}

#[test]
fn unary_signs_stack_and_apply_after_binary_operators() {
    assert_eq!(evaluate("--3"), Ok(3.0));
    assert_eq!(evaluate("-(-3)"), Ok(3.0));
    assert_eq!(evaluate("+4"), Ok(4.0));
    assert_eq!(evaluate("2*-3"), Ok(-6.0));
    assert_eq!(evaluate("2--3"), Ok(5.0));
}

#[test]
fn decimal_literals() {
    assert_eq!(evaluate("0.5+.25"), Ok(0.75));
    assert_eq!(evaluate("1.+1"), Ok(2.0));
}

#[test]
fn whitespace_is_ignored() {
    assert_eq!(evaluate("  2 +\t3 *\n4 "), Ok(14.0));
}

#[test]
fn names_are_case_insensitive() {
    assert_eq!(evaluate("SQRT(16)"), Ok(4.0));
    assert_close("PI", std::f64::consts::PI);
}

#[test]
fn single_argument_functions() {
    assert_eq!(evaluate("sqrt(16)"), Ok(4.0));
    assert_eq!(evaluate("abs(-3)"), Ok(3.0));
    assert_eq!(evaluate("floor(2.7)"), Ok(2.0));
    assert_eq!(evaluate("ceil(2.1)"), Ok(3.0));
    assert_eq!(evaluate("round(2.5)"), Ok(3.0));
    assert_eq!(evaluate("round(-2.5)"), Ok(-3.0));
    assert_eq!(evaluate("exp(0)"), Ok(1.0));
    assert_eq!(evaluate("sin(0)"), Ok(0.0));
    assert_eq!(evaluate("cos(0)"), Ok(1.0));
    assert_eq!(evaluate("tan(0)"), Ok(0.0));
    assert_close("ln(e)", 1.0);
    assert_close("log(1000)", 3.0);
    assert_close("sqrt(2)*sqrt(2)", 2.0);
}

#[test]
fn constants() {
    assert_close("pi", std::f64::consts::PI);
    assert_close("e", std::f64::consts::E);
    assert_close("2*pi", 2.0 * std::f64::consts::PI);
    assert_close("-e^2", -(std::f64::consts::E * std::f64::consts::E));
}

#[test]
fn empty_and_blank_input() {
    assert_eq!(evaluate(""), Err(CalcError::Empty));
    assert_eq!(evaluate("  \t "), Err(CalcError::Empty));
}

#[test]
fn incomplete_input_reports_the_end() {
    assert_eq!(evaluate("2+"), Err(CalcError::UnexpectedEnd));
    assert_eq!(evaluate("--"), Err(CalcError::UnexpectedEnd));
    assert_eq!(evaluate("("), Err(CalcError::UnexpectedEnd));
}

#[test]
fn operator_without_left_operand_is_unexpected() {
    assert_eq!(
        evaluate("*2"),
        Err(CalcError::UnexpectedToken { position: 0 })
    );
    assert_eq!(
        evaluate("^"),
        Err(CalcError::UnexpectedToken { position: 0 })
    );
    assert_eq!(
        evaluate(")"),
        Err(CalcError::UnexpectedToken { position: 0 })
    );
}

#[test]
fn unclosed_parenthesis_points_at_the_open_paren() {
    assert_eq!(
        evaluate("(2+3"),
        Err(CalcError::UnclosedParenthesis { position: 0 })
    );
    assert_eq!(
        evaluate("2+(3*(4"),
        Err(CalcError::UnclosedParenthesis { position: 5 })
    );
    assert_eq!(
        evaluate("sqrt(2"),
        Err(CalcError::UnclosedParenthesis { position: 4 })
    );
}

#[test]
fn stray_or_adjacent_tokens_are_unexpected() {
    assert_eq!(
        evaluate("2+3)"),
        Err(CalcError::UnexpectedToken { position: 3 })
    );
    assert_eq!(
        evaluate("()"),
        Err(CalcError::UnexpectedToken { position: 1 })
    );
    assert_eq!(
        evaluate("2 3"),
        Err(CalcError::UnexpectedToken { position: 2 })
    );
    assert_eq!(
        evaluate("1.2.3"),
        Err(CalcError::UnexpectedToken { position: 3 })
    );
    assert_eq!(
        evaluate("(2+3 4)"),
        Err(CalcError::UnexpectedToken { position: 5 })
    );
}

#[test]
fn foreign_characters_are_reported_with_their_position() {
    assert_eq!(
        evaluate("2 $ 3"),
        Err(CalcError::UnexpectedChar {
            position: 2,
            character: '$'
        })
    );
    assert_eq!(
        evaluate("2×3"),
        Err(CalcError::UnexpectedChar {
            position: 1,
            character: '×'
        })
    );
    // `1..2` is the literal `1.` followed by the literal `.2`: the second number is the unexpected
    // token. A `.` with no digit after it is the character the grammar lacks.
    assert_eq!(
        evaluate("1..2"),
        Err(CalcError::UnexpectedToken { position: 2 })
    );
    assert_eq!(
        evaluate("2 . 3"),
        Err(CalcError::UnexpectedChar {
            position: 2,
            character: '.'
        })
    );
}

#[test]
fn unknown_names() {
    assert_eq!(
        evaluate("foo"),
        Err(CalcError::UnknownName {
            position: 0,
            name: "foo".to_owned()
        })
    );
    // A function name used without `(`.
    assert_eq!(
        evaluate("sqrt 4"),
        Err(CalcError::UnknownName {
            position: 0,
            name: "sqrt".to_owned()
        })
    );
    // A name that is neither a constant nor a function, called or juxtaposed.
    assert_eq!(
        evaluate("foo(2)"),
        Err(CalcError::UnknownName {
            position: 0,
            name: "foo".to_owned()
        })
    );
    assert_eq!(
        evaluate("2foo"),
        Err(CalcError::UnknownName {
            position: 1,
            name: "foo".to_owned()
        })
    );
    // `pi3` is one name, not `pi` followed by `3`.
    assert_eq!(
        evaluate("pi3"),
        Err(CalcError::UnknownName {
            position: 0,
            name: "pi3".to_owned()
        })
    );
}

#[test]
fn exponent_literals() {
    assert_eq!(evaluate("1e5"), Ok(100_000.0));
    assert_eq!(evaluate("1.5E3"), Ok(1500.0));
    assert_eq!(evaluate("2e-3"), Ok(0.002));
    assert_eq!(evaluate("2e+2+1"), Ok(201.0));
    assert_eq!(evaluate("-1e-7"), Ok(-1e-7));
    // `1e` has no exponent digits, so it is `1` times the constant `e`.
    assert_close("1e", std::f64::consts::E);
    // `2e-` is `2*e` minus an operand that is missing.
    assert_eq!(evaluate("2e-"), Err(CalcError::UnexpectedEnd));
    // An exponent too large for f64 is an overflow, like any other literal.
    assert_eq!(evaluate("1e400"), Err(CalcError::Overflow));
}

#[test]
fn division_by_zero() {
    assert_eq!(evaluate("1/0"), Err(CalcError::DivisionByZero));
    // `0%` is zero, so this divides by zero.
    assert_eq!(evaluate("1/0%"), Err(CalcError::DivisionByZero));
    assert_eq!(evaluate("0/0"), Err(CalcError::DivisionByZero));
    assert_eq!(evaluate("0^-1"), Err(CalcError::DivisionByZero));
}

#[test]
fn functions_outside_their_domain() {
    assert_eq!(
        evaluate("sqrt(-1)"),
        Err(CalcError::Domain { function: "sqrt" })
    );
    assert_eq!(evaluate("ln(0)"), Err(CalcError::Domain { function: "ln" }));
    assert_eq!(
        evaluate("log(-5)"),
        Err(CalcError::Domain { function: "log" })
    );
}

#[test]
fn negative_base_with_fractional_power_is_undefined() {
    assert_eq!(evaluate("(-8)^(1/3)"), Err(CalcError::Undefined));
}

#[test]
fn results_that_overflow_are_errors_not_infinity() {
    assert_eq!(evaluate("10^400"), Err(CalcError::Overflow));
    assert_eq!(evaluate("2^2000"), Err(CalcError::Overflow));
    assert_eq!(evaluate("exp(1000)"), Err(CalcError::Overflow));
    assert_eq!(evaluate("-10^400"), Err(CalcError::Overflow));
}

#[test]
fn the_longest_literal_in_range_stays_finite() {
    // 251 characters: well below f64's range, so it parses to a finite value.
    let digits = format!("1{}", "0".repeat(250));
    assert!(evaluate(&digits).is_ok());
    // A product of two in-range values can still leave f64's range.
    assert_eq!(evaluate("(10^200)*(10^200)"), Err(CalcError::Overflow));
}

#[test]
fn input_at_the_limit_is_accepted_and_longer_input_is_rejected() {
    let at_limit = format!("1{}", " ".repeat(MAX_INPUT_CHARS - 1));
    assert_eq!(evaluate(&at_limit), Ok(1.0));

    let too_long = "1".repeat(MAX_INPUT_CHARS + 1);
    assert_eq!(
        evaluate(&too_long),
        Err(CalcError::TooLong {
            max: MAX_INPUT_CHARS
        })
    );
}

#[test]
fn nesting_within_the_limit_is_accepted() {
    let nested = format!("{}1{}", "(".repeat(60), ")".repeat(60));
    assert_eq!(evaluate(&nested), Ok(1.0));
    let signs = format!("{}1", "-".repeat(60));
    assert_eq!(evaluate(&signs), Ok(1.0));
}

#[test]
fn nesting_past_the_limit_is_rejected_without_recursing_further() {
    let parens = format!("{}1{}", "(".repeat(70), ")".repeat(70));
    assert_eq!(
        evaluate(&parens),
        Err(CalcError::TooDeep { max: MAX_DEPTH })
    );
    let signs = format!("{}1", "-".repeat(70));
    assert_eq!(evaluate(&signs), Err(CalcError::TooDeep { max: MAX_DEPTH }));
    let powers = "2^".repeat(70) + "1";
    assert_eq!(
        evaluate(&powers),
        Err(CalcError::TooDeep { max: MAX_DEPTH })
    );
}

#[test]
fn hostile_inputs_return_errors_and_never_panic() {
    for input in [
        "(", ")", "^", "--", "1..2", "sqrt((", "@", "pi(", "0x10", "2e-", "((((", "2^^2", "%%",
        "1 2 3", "\u{0}", "é", "🙂", "(()", "1)(2",
    ] {
        assert!(evaluate(input).is_err(), "{input:?} should be an error");
    }
}

#[test]
fn error_messages_are_readable() {
    assert_eq!(CalcError::DivisionByZero.to_string(), "division by zero");
    assert_eq!(
        CalcError::Domain { function: "sqrt" }.to_string(),
        "sqrt is undefined for this value"
    );
    assert_eq!(
        CalcError::UnknownName {
            position: 0,
            name: "foo".to_owned()
        }
        .to_string(),
        "unknown name 'foo'"
    );
}

#[test]
fn format_integers_and_simple_decimals() {
    assert_eq!(format_number(14.0), "14");
    assert_eq!(format_number(-2.5), "-2.5");
    assert_eq!(format_number(1024.0), "1024");
    assert_eq!(format_number(1234.5678), "1234.5678");
    assert_eq!(format_number(100_000_000_000_000.0), "100000000000000");
}

#[test]
fn format_zero_including_negative_zero() {
    assert_eq!(format_number(0.0), "0");
    assert_eq!(format_number(-0.0), "0");
}

#[test]
fn format_hides_binary_rounding_noise() {
    assert_eq!(format_number(value("0.1+0.2")), "0.3");
    assert_eq!(format_number(value("2^10")), "1024");
}

#[test]
fn format_keeps_twelve_significant_digits() {
    assert_eq!(format_number(1.0 / 3.0), "0.333333333333");
    assert_eq!(format_number(2.0 / 3.0), "0.666666666667");
    assert_eq!(format_number(123_456_789.123_456_789), "123456789.123");
}

#[test]
fn format_uses_scientific_notation_outside_the_fixed_range() {
    assert_eq!(format_number(1e-7), "1e-7");
    assert_eq!(format_number(-1e-7), "-1e-7");
    assert_eq!(format_number(1e15), "1e15");
    assert_eq!(format_number(1.5e20), "1.5e20");
    assert_eq!(format_number(2f64.powi(53)), "9.00719925474e15");
    // The smallest value that still uses fixed notation.
    assert_eq!(format_number(1e-6), "0.000001");
}

#[test]
fn format_non_finite_values_without_panicking() {
    assert_eq!(format_number(f64::INFINITY), "inf");
    assert_eq!(format_number(f64::NAN), "NaN");
}

#[test]
fn a_typed_expression_formats_to_the_shown_result() {
    assert_eq!(format_number(value("2+3*4")), "14");
    assert_eq!(format_number(value("2/3")), "0.666666666667");
}
