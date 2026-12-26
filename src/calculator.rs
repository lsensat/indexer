pub fn calculate(input: &str) -> Option<Result<String, &'static str>> {
    let input = input.trim();
    let (expression, explicit) = input
        .strip_prefix('=')
        .map_or((input, false), |rest| (rest.trim(), true));
    if !explicit
        && (!expression
            .starts_with(|c: char| c.is_ascii_digit() || matches!(c, '(' | '+' | '-' | '.'))
            || !expression
                .bytes()
                .any(|c| matches!(c, b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'('))
            || !expression.bytes().all(|c| {
                c.is_ascii_digit()
                    || c.is_ascii_whitespace()
                    || matches!(
                        c,
                        b'.' | b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'(' | b')' | b'e' | b'E'
                    )
            }))
    {
        return None;
    }
    if expression.is_empty() {
        return Some(Err("Type an expression to calculate."));
    }
    if expression.len() > 200 {
        return Some(Err("This expression is too long."));
    }
    let mut parser = Parser {
        input: expression.as_bytes(),
        position: 0,
    };
    Some(parser.sum().and_then(|value| {
        if parser.peek().is_some() {
            return Err("Check the expression.");
        }
        if !value.is_finite() {
            return Err("Result is out of range.");
        }
        let value = if value == 0.0 { 0.0 } else { value };
        Ok(value.to_string())
    }))
}

type Value = Result<f64, &'static str>;

struct Parser<'a> {
    input: &'a [u8],
    position: usize,
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<u8> {
        while self
            .input
            .get(self.position)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.position += 1;
        }
        self.input.get(self.position).copied()
    }

    fn consume(&mut self, symbol: u8) -> bool {
        if self.peek() != Some(symbol) {
            return false;
        }
        self.position += 1;
        true
    }

    fn sum(&mut self) -> Value {
        let mut result = self.product()?;
        while let Some(operator @ (b'+' | b'-')) = self.peek() {
            self.position += 1;
            let rhs = self.product()?;
            if operator == b'+' {
                result += rhs;
            } else {
                result -= rhs;
            }
        }
        Ok(result)
    }

    fn product(&mut self) -> Value {
        let mut result = self.signed()?;
        while let Some(operator @ (b'*' | b'/' | b'%')) = self.peek() {
            self.position += 1;
            let rhs = self.signed()?;
            if operator != b'*' && rhs == 0.0 {
                return Err("Cannot divide by zero.");
            }
            result = match operator {
                b'*' => result * rhs,
                b'/' => result / rhs,
                _ => result % rhs,
            };
        }
        Ok(result)
    }

    fn signed(&mut self) -> Value {
        if self.consume(b'+') {
            return self.signed();
        }
        if self.consume(b'-') {
            return self.signed().map(|value| -value);
        }
        let base = self.atom()?;
        if self.consume(b'^') {
            return Ok(base.powf(self.signed()?));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Value {
        if self.consume(b'(') {
            let value = self.sum()?;
            return if self.consume(b')') {
                Ok(value)
            } else {
                Err("Add a closing parenthesis.")
            };
        }
        self.peek();
        let from = self.position;
        while self
            .input
            .get(self.position)
            .is_some_and(|c| c.is_ascii_digit() || *c == b'.')
        {
            self.position += 1;
        }
        if self
            .input
            .get(self.position)
            .is_some_and(|c| matches!(c, b'e' | b'E'))
        {
            self.position += 1;
            if self
                .input
                .get(self.position)
                .is_some_and(|c| matches!(c, b'+' | b'-'))
            {
                self.position += 1;
            }
            while self
                .input
                .get(self.position)
                .is_some_and(u8::is_ascii_digit)
            {
                self.position += 1;
            }
        }
        std::str::from_utf8(&self.input[from..self.position])
            .ok()
            .and_then(|text| text.parse().ok())
            .ok_or("Check the expression.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arithmetic_respects_precedence_without_stealing_filename_queries() {
        assert_eq!(calculate("12 * (4 + 3)"), Some(Ok("84".into())));
        assert_eq!(calculate("= -2^2 + 2^3^2"), Some(Ok("508".into())));
        assert_eq!(calculate("1e3 / 2"), Some(Ok("500".into())));
        assert_eq!(calculate("1/0"), Some(Err("Cannot divide by zero.")));
        assert_eq!(calculate("*.pdf"), None);
        assert_eq!(calculate("*"), None);
        assert_eq!(calculate("123"), None);
    }
}
