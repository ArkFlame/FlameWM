//! The calculator's expression and the rules that edit it. Pure: the window feeds it key and button
//! presses and paints what it reports, so the editing rules are tested without a display.

use flamewm_calculator::{CalcError, MAX_INPUT_CHARS, evaluate, format_number};

/// The expression on the display, and the error from the last `=` that did not evaluate.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Pad {
    expression: String,
    /// Set by a failed `=` and cleared by the next edit: an error stays up until the user types on,
    /// and never shows while the expression is still being typed.
    error: Option<CalcError>,
    /// Set by a successful `=` and cleared by any edit. While it is set, a digit, dot or name
    /// starts a new expression, as in KCalc; an operator carries on from the result.
    showing_result: bool,
}

impl Pad {
    /// The expression as typed, or the last result after `=`. Empty before anything is typed.
    #[must_use]
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// The error from the last `=` that did not evaluate, until the next edit.
    #[must_use]
    pub fn error(&self) -> Option<&CalcError> {
        self.error.as_ref()
    }

    /// The live value of the expression. `None` while it is empty or does not evaluate yet, so an
    /// unfinished expression shows no preview.
    #[must_use]
    pub fn preview(&self) -> Option<f64> {
        evaluate(&self.expression).ok()
    }

    /// Appends the characters of `text` that the grammar can use. Typographic signs map to their
    /// operators and other characters are dropped. The expression never grows past
    /// `MAX_INPUT_CHARS`. Text that adds nothing changes nothing, so the error stays on screen.
    /// After `=`, a digit, dot or name starts a new expression, and an operator continues the
    /// result.
    pub fn insert(&mut self, text: &str) {
        let typed: String = text.chars().filter_map(normalize).collect();
        let Some(first) = typed.chars().next() else {
            return;
        };
        if std::mem::take(&mut self.showing_result) && starts_new_expression(first) {
            self.expression.clear();
        }
        let mut length = self.expression.chars().count();
        for character in typed.chars() {
            if length >= MAX_INPUT_CHARS {
                break;
            }
            self.expression.push(character);
            self.error = None;
            length += 1;
        }
    }

    /// Deletes the last character.
    pub fn backspace(&mut self) {
        self.error = None;
        self.showing_result = false;
        self.expression.pop();
    }

    /// Empties the expression.
    pub fn clear(&mut self) {
        self.error = None;
        self.showing_result = false;
        self.expression.clear();
    }

    /// Replaces the expression with its value, so typing carries on from the result. When the
    /// expression does not evaluate, it is kept and the error is recorded instead.
    pub fn equals(&mut self) {
        match evaluate(&self.expression) {
            Ok(value) => {
                self.expression = format_number(value);
                self.error = None;
                self.showing_result = true;
            }
            Err(error) => {
                self.error = Some(error);
                self.showing_result = false;
            }
        }
    }
}

/// Whether `first`, typed right after `=`, begins a new expression rather than continuing the
/// result. Digits, a dot and names do; operators and brackets carry on from the result.
fn starts_new_expression(first: char) -> bool {
    first.is_ascii_digit() || first == '.' || first.is_ascii_alphabetic()
}

/// The character the expression keeps for a typed `character`, or `None` when the grammar has no
/// use for it.
fn normalize(character: char) -> Option<char> {
    match character {
        '×' => Some('*'),
        '÷' => Some('/'),
        '−' => Some('-'),
        ' ' | '.' | '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' => Some(character),
        _ if character.is_ascii_alphanumeric() => Some(character),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Pad {
        let mut pad = Pad::default();
        pad.insert(text);
        pad
    }

    #[test]
    fn typed_expression_previews_its_value() {
        let pad = typed("2+3*4");
        assert_eq!(pad.expression(), "2+3*4");
        assert_eq!(pad.preview(), Some(14.0));
        assert_eq!(pad.error(), None);
    }

    #[test]
    fn an_unfinished_expression_previews_nothing_and_shows_no_error_until_equals() {
        let pad = typed("2+");
        assert_eq!(pad.preview(), None);
        assert_eq!(pad.error(), None);
    }

    #[test]
    fn a_blank_expression_previews_nothing() {
        assert_eq!(Pad::default().preview(), None);
        assert_eq!(typed("   ").preview(), None);
    }

    #[test]
    fn equals_replaces_the_expression_with_its_value_and_typing_carries_on() {
        let mut pad = typed("2+3*4");
        pad.equals();
        assert_eq!(pad.expression(), "14");
        assert_eq!(pad.error(), None);
        pad.insert("*2");
        assert_eq!(pad.preview(), Some(28.0));
    }

    #[test]
    fn a_failed_equals_keeps_the_expression_and_its_error_until_the_next_edit() {
        let mut pad = typed("2+");
        pad.equals();
        assert_eq!(pad.expression(), "2+");
        assert_eq!(pad.error(), Some(&CalcError::UnexpectedEnd));
        pad.insert("3");
        assert_eq!(pad.error(), None);
        assert_eq!(pad.preview(), Some(5.0));
    }

    #[test]
    fn an_insert_that_adds_nothing_keeps_the_error() {
        let mut pad = typed("2+");
        pad.equals();
        pad.insert("$");
        assert_eq!(pad.error(), Some(&CalcError::UnexpectedEnd));
        assert_eq!(pad.expression(), "2+");
    }

    #[test]
    fn equals_on_a_blank_expression_reports_that_nothing_was_typed() {
        let mut pad = Pad::default();
        pad.equals();
        assert_eq!(pad.error(), Some(&CalcError::Empty));
        assert_eq!(pad.expression(), "");
    }

    #[test]
    fn division_by_zero_is_reported_and_the_expression_is_kept() {
        let mut pad = typed("1/0");
        pad.equals();
        assert_eq!(pad.error(), Some(&CalcError::DivisionByZero));
        assert_eq!(pad.expression(), "1/0");
    }

    #[test]
    fn typographic_signs_become_operators() {
        let pad = typed("2×3÷1−4");
        assert_eq!(pad.expression(), "2*3/1-4");
        assert_eq!(pad.preview(), Some(2.0));
    }

    #[test]
    fn characters_the_grammar_does_not_use_are_dropped() {
        assert_eq!(typed("2$3,=").expression(), "23");
        assert_eq!(typed("sqrt(16)").preview(), Some(4.0));
    }

    #[test]
    fn the_expression_stops_at_the_input_limit() {
        let mut pad = Pad::default();
        pad.insert(&"9".repeat(MAX_INPUT_CHARS + 40));
        assert_eq!(pad.expression().chars().count(), MAX_INPUT_CHARS);
        pad.insert("1");
        assert_eq!(pad.expression().chars().count(), MAX_INPUT_CHARS);
    }

    #[test]
    fn backspace_and_clear_edit_the_end_and_never_panic_when_empty() {
        let mut pad = typed("12");
        pad.backspace();
        assert_eq!(pad.expression(), "1");
        pad.backspace();
        pad.backspace();
        assert_eq!(pad.expression(), "");
        pad.insert("5");
        pad.clear();
        assert_eq!(pad.expression(), "");
        assert_eq!(pad.error(), None);
    }

    #[test]
    fn a_result_in_scientific_notation_reads_back_for_further_typing() {
        let mut pad = typed("1e-7");
        pad.equals();
        assert_eq!(pad.expression(), "1e-7");
        pad.insert("+1");
        assert_eq!(pad.preview(), Some(1.0 + 1e-7));
    }

    #[test]
    fn a_digit_after_equals_starts_a_new_expression() {
        let mut pad = typed("2+3*4");
        pad.equals();
        pad.insert("7");
        assert_eq!(pad.expression(), "7");
        assert_eq!(pad.preview(), Some(7.0));
    }

    #[test]
    fn a_dot_or_a_name_after_equals_starts_a_new_expression() {
        let mut pad = typed("2+3");
        pad.equals();
        pad.insert(".");
        assert_eq!(pad.expression(), ".");
        pad.clear();
        pad.insert("5");
        pad.equals();
        pad.insert("pi");
        assert_eq!(pad.expression(), "pi");
        assert_eq!(pad.preview(), Some(std::f64::consts::PI));
    }

    #[test]
    fn an_operator_after_equals_continues_from_the_result() {
        let mut pad = typed("6/3");
        pad.equals();
        pad.insert("+");
        pad.insert("1");
        assert_eq!(pad.expression(), "2+1");
        assert_eq!(pad.preview(), Some(3.0));
    }

    #[test]
    fn backspace_after_equals_edits_the_result_and_later_digits_append() {
        let mut pad = typed("12+2");
        pad.equals();
        assert_eq!(pad.expression(), "14");
        pad.backspace();
        assert_eq!(pad.expression(), "1");
        pad.insert("5");
        assert_eq!(pad.expression(), "15");
    }

    #[test]
    fn text_that_adds_nothing_after_equals_keeps_the_result_state() {
        let mut pad = typed("2*7");
        pad.equals();
        pad.insert("$");
        assert_eq!(pad.expression(), "14");
        pad.insert("3");
        assert_eq!(pad.expression(), "3");
    }

    #[test]
    fn percent_is_a_postfix_and_juxtaposed_operands_preview() {
        assert_eq!(typed("50%").preview(), Some(0.5));
        assert_eq!(typed("200%*3").preview(), Some(6.0));
        assert_eq!(typed("2pi").preview(), Some(2.0 * std::f64::consts::PI));
    }
}
