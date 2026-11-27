//! Recursive-descent arithmetic expression parser and evaluator.

/// Evaluates `input` as a math expression.
///
/// Returns `Some((value, triggered))` where `triggered` is `true` only when the
/// input contains an actual operation, function call, or non-decimal literal
/// (so plain words like `e` or bare numbers like `42` don't clutter app search).
#[must_use]
pub fn evaluate(input: &str) -> Option<(f64, bool)> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = Parser::new(&tokens);
    let value = parser.parse_expr()?;
    if parser.pos != tokens.len() || !value.is_finite() {
        return None;
    }
    Some((clean_zero(value), parser.triggered))
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(f64, bool), // (value, is_radix_literal)
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
    Comma,
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            '+' | '＋' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            '-' | '−' | '－' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            '*' | '×' | '＊' => {
                if ch == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
                    tokens.push(Token::Caret);
                    i += 2;
                } else {
                    tokens.push(Token::Star);
                    i += 1;
                }
            }
            '/' | '÷' | '／' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            '%' => {
                tokens.push(Token::Percent);
                i += 1;
            }
            '^' => {
                tokens.push(Token::Caret);
                i += 1;
            }
            '(' | '（' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' | '）' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            'π' => {
                tokens.push(Token::Ident("pi".to_owned()));
                i += 1;
            }
            c if c.is_ascii_digit() || c == '.' => {
                let (token, next) = parse_number(&chars, i)?;
                tokens.push(token);
                i = next;
            }
            c if c.is_ascii_alphabetic() => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let ident: String = chars[start..i].iter().collect();
                tokens.push(Token::Ident(ident.to_ascii_lowercase()));
            }
            _ => return None,
        }
    }
    Some(tokens)
}

#[allow(
    clippy::cast_precision_loss,
    reason = "calculator operates in f64 precision"
)]
fn parse_number(chars: &[char], start: usize) -> Option<(Token, usize)> {
    // Hex / binary / octal literals: 0xff, 0b1010, 0o755
    if chars[start] == '0' && start + 2 < chars.len() {
        let radix = match chars[start + 1] {
            'x' | 'X' => Some(16),
            'b' | 'B' => Some(2),
            'o' | 'O' => Some(8),
            _ => None,
        };
        if let Some(radix) = radix {
            let mut i = start + 2;
            let mut digits = String::new();
            while i < chars.len() && (chars[i].is_digit(radix) || chars[i] == '_') {
                if chars[i] != '_' {
                    digits.push(chars[i]);
                }
                i += 1;
            }
            if digits.is_empty() {
                return None;
            }
            let value = u64::from_str_radix(&digits, radix).ok()?;
            return Some((Token::Number(value as f64, true), i));
        }
    }

    let mut i = start;
    let mut text = String::new();
    let mut has_dot = false;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_ascii_digit() {
            text.push(ch);
            i += 1;
        } else if ch == '.' && !has_dot {
            has_dot = true;
            text.push('.');
            i += 1;
        } else if ch == '_' {
            i += 1;
        } else if ch == ','
            && !has_dot
            && !text.is_empty()
            && i + 3 < chars.len()
            && chars[i + 1].is_ascii_digit()
            && chars[i + 2].is_ascii_digit()
            && chars[i + 3].is_ascii_digit()
            && (i + 4 >= chars.len() || !chars[i + 4].is_ascii_digit())
        {
            // Thousands separator like 1,000 (not a function argument comma).
            i += 1;
        } else {
            break;
        }
    }

    // Scientific notation: 1e6, 2.5e-3
    if i < chars.len() && matches!(chars[i], 'e' | 'E') {
        let mut exp_i = i + 1;
        if exp_i < chars.len() && matches!(chars[exp_i], '+' | '-') {
            exp_i += 1;
        }
        let digit_start = exp_i;
        while exp_i < chars.len() && chars[exp_i].is_ascii_digit() {
            exp_i += 1;
        }
        if exp_i > digit_start {
            text.extend(&chars[i..exp_i]);
            i = exp_i;
        }
    }

    let value: f64 = text.parse().ok()?;
    Some((Token::Number(value, false), i))
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    triggered: bool,
}

impl<'a> Parser<'a> {
    const fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            triggered: false,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let token = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(token)
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut lhs = self.parse_term()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Plus => {
                    self.pos += 1;
                    self.triggered = true;
                    let (rhs, is_percent) = self.parse_term_percent()?;
                    lhs = if is_percent {
                        lhs * (1.0 + rhs)
                    } else {
                        lhs + rhs
                    };
                }
                Token::Minus => {
                    self.pos += 1;
                    self.triggered = true;
                    let (rhs, is_percent) = self.parse_term_percent()?;
                    lhs = if is_percent {
                        lhs * (1.0 - rhs)
                    } else {
                        lhs - rhs
                    };
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    /// Parses a term and reports whether it was a simple postfix percentage
    /// (for `100 + 20% = 120` and `200 - 15% = 170`).
    fn parse_term_percent(&mut self) -> Option<(f64, bool)> {
        let start = self.pos;
        let val = self.parse_term()?;
        let is_simple_percent = self.pos == start + 2
            && matches!(self.tokens.get(start), Some(Token::Number(_, _)))
            && matches!(self.tokens.get(start + 1), Some(Token::Percent));
        Some((val, is_simple_percent))
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut lhs = self.parse_power()?;
        loop {
            match self.peek() {
                Some(Token::Star) => {
                    self.pos += 1;
                    self.triggered = true;
                    lhs *= self.parse_power()?;
                }
                Some(Token::Slash) => {
                    self.pos += 1;
                    self.triggered = true;
                    let rhs = self.parse_power()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs /= rhs;
                }
                Some(Token::Percent) => {
                    // Postfix percent if followed by end, operator, comma, or `)`
                    let next_is_rhs = matches!(
                        self.tokens.get(self.pos + 1),
                        Some(Token::Number(_, _) | Token::Ident(_) | Token::LParen)
                    );
                    self.pos += 1;
                    self.triggered = true;
                    if next_is_rhs {
                        let rhs = self.parse_power()?;
                        if rhs == 0.0 {
                            return None;
                        }
                        lhs %= rhs;
                    } else {
                        lhs /= 100.0;
                    }
                }
                // Implicit multiplication: `2pi`, `3(4+5)`, `(2+3)(4+5)`
                Some(Token::LParen | Token::Ident(_)) => {
                    self.triggered = true;
                    lhs *= self.parse_power()?;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.pos += 1;
            self.triggered = true;
            let exp = self.parse_power()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(Token::Plus) => {
                self.pos += 1;
                self.triggered = true;
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.pos += 1;
                self.triggered = true;
                self.parse_unary().map(|v| -v)
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Option<f64> {
        let mut val = self.parse_primary()?;
        while matches!(self.peek(), Some(Token::Percent)) {
            let next_is_rhs = matches!(
                self.tokens.get(self.pos + 1),
                Some(Token::Number(_, _) | Token::Ident(_) | Token::LParen)
            );
            if next_is_rhs {
                break;
            }
            self.pos += 1;
            self.triggered = true;
            val /= 100.0;
        }
        Some(val)
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.next()?.clone() {
            Token::Number(value, is_radix) => {
                if is_radix {
                    self.triggered = true;
                }
                Some(value)
            }
            Token::LParen => {
                let value = self.parse_expr()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return None;
                }
                Some(value)
            }
            Token::Ident(name) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.pos += 1;
                    self.triggered = true;
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        loop {
                            args.push(self.parse_expr()?);
                            if matches!(self.peek(), Some(Token::Comma)) {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    if !matches!(self.next(), Some(Token::RParen)) {
                        return None;
                    }
                    apply_function(&name, &args)
                } else {
                    match name.as_str() {
                        "pi" => Some(std::f64::consts::PI),
                        "e" => Some(std::f64::consts::E),
                        "tau" => Some(std::f64::consts::TAU),
                        _ => None,
                    }
                }
            }
            _ => None,
        }
    }
}

fn apply_function(name: &str, args: &[f64]) -> Option<f64> {
    match (name, args) {
        ("sqrt", [x]) => Some(x.sqrt()),
        ("abs", [x]) => Some(x.abs()),
        ("sin", [x]) => Some(x.sin()),
        ("cos", [x]) => Some(x.cos()),
        ("tan", [x]) => Some(x.tan()),
        ("asin", [x]) => Some(x.asin()),
        ("acos", [x]) => Some(x.acos()),
        ("atan", [x]) => Some(x.atan()),
        ("ln", [x]) => Some(x.ln()),
        ("log" | "log10", [x]) => Some(x.log10()),
        ("log2", [x]) => Some(x.log2()),
        ("exp", [x]) => Some(x.exp()),
        ("floor", [x]) => Some(x.floor()),
        ("ceil", [x]) => Some(x.ceil()),
        ("round", [x]) => Some(x.round()),
        ("pow", [a, b]) => Some(a.powf(*b)),
        ("min", [first, rest @ ..]) => Some(rest.iter().copied().fold(*first, f64::min)),
        ("max", [first, rest @ ..]) => Some(rest.iter().copied().fold(*first, f64::max)),
        _ => None,
    }
}

fn clean_zero(value: f64) -> f64 {
    if value.abs() < 1e-12 { 0.0 } else { value }
}
