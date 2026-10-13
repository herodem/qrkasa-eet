//! Keypad calculator: whole crowns with `+`, `−` and `×` (multiplication first),
//! e.g. `800 + 2 × 150` = 1 100. A leading `−` makes a payout (negative amount).

/// Longest number (in digits) and the largest result, in whole crowns.
const MAX_DIGITS: usize = 7;
const MAX_CROWNS: i64 = 9_999_999;
/// Longest expression, so the display stays readable.
const MAX_LEN: usize = 40;

/// The typed expression, internally digits and `+`, `-`, `*`.
#[derive(Debug, Default, Clone)]
pub struct Calc {
    expr: String,
}

fn is_op(c: char) -> bool {
    matches!(c, '+' | '-' | '*')
}

impl Calc {
    pub fn clear(&mut self) {
        self.expr.clear();
    }

    pub fn backspace(&mut self) {
        self.expr.pop();
    }

    /// A key from the keypad: a digit, `+`, `−` / `-` or `×` / `*`.
    pub fn key(&mut self, k: &str) {
        match k {
            "+" => self.op('+'),
            "−" | "-" => self.op('-'),
            "×" | "*" => self.op('*'),
            d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => self.digit(d.chars().next().unwrap()),
            _ => {}
        }
    }

    fn digit(&mut self, d: char) {
        let current = self.expr.rsplit(is_op).next().unwrap_or("");
        if current.len() >= MAX_DIGITS || (current.is_empty() && d == '0') || self.expr.len() >= MAX_LEN {
            return;
        }
        self.expr.push(d);
    }

    fn op(&mut self, o: char) {
        match self.expr.chars().last() {
            // only a payout can start with an operator
            None => {
                if o == '-' {
                    self.expr.push('-');
                }
            }
            Some(last) if is_op(last) => {
                self.expr.pop();
                if !self.expr.is_empty() {
                    self.expr.push(o);
                } else if o == '-' {
                    self.expr.push('-');
                }
            }
            Some(_) => {
                if self.expr.len() < MAX_LEN {
                    self.expr.push(o);
                }
            }
        }
    }

    /// The result in whole crowns; 0 when nothing is typed, `None` when too large.
    /// A trailing operator is ignored.
    pub fn crowns(&self) -> Option<i64> {
        let mut total: i64 = 0;
        let mut term: i64 = 1;
        let mut sign: i64 = 1;
        let mut num = String::new();
        let mut any = false;
        let mut chars = self.expr.chars().peekable();
        if chars.peek() == Some(&'-') {
            sign = -1;
            chars.next();
        }
        let flush = |num: &mut String, term: &mut i64| -> Option<()> {
            let n: i64 = num.parse().ok()?;
            *term = term.checked_mul(n)?;
            num.clear();
            Some(())
        };
        for c in chars {
            if c.is_ascii_digit() {
                num.push(c);
                continue;
            }
            if num.is_empty() {
                continue;
            }
            flush(&mut num, &mut term)?;
            any = true;
            if c != '*' {
                total = total.checked_add(sign * term)?;
                term = 1;
                sign = if c == '-' { -1 } else { 1 };
            }
        }
        if !num.is_empty() {
            flush(&mut num, &mut term)?;
            any = true;
        }
        // a trailing "+" / "−" has already added the last term
        if any && !self.expr.ends_with(['+', '-']) {
            total = total.checked_add(sign * term)?;
        }
        (total.abs() <= MAX_CROWNS).then_some(total)
    }

    /// The expression for the display (`800 + 2 × 150`), empty when it is just a number.
    pub fn display(&self) -> String {
        if !self.expr.chars().skip(1).any(is_op) {
            return String::new();
        }
        let mut out = String::new();
        for (i, c) in self.expr.chars().enumerate() {
            match c {
                '+' => out.push_str(" + "),
                '-' if i == 0 => out.push('−'),
                '-' => out.push_str(" − "),
                '*' => out.push_str(" × "),
                d => out.push(d),
            }
        }
        out.trim_end().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc(keys: &str) -> Calc {
        let mut c = Calc::default();
        for k in keys.chars() {
            c.key(&k.to_string());
        }
        c
    }

    #[test]
    fn evaluates() {
        assert_eq!(calc("").crowns(), Some(0));
        assert_eq!(calc("800").crowns(), Some(800));
        assert_eq!(calc("800+2×150").crowns(), Some(1100));
        assert_eq!(calc("2×150+800").crowns(), Some(1100));
        assert_eq!(calc("300−50").crowns(), Some(250));
        assert_eq!(calc("−50").crowns(), Some(-50));
        assert_eq!(calc("−2×50+30").crowns(), Some(-70));
        assert_eq!(calc("100+").crowns(), Some(100));
        assert_eq!(calc("100×").crowns(), Some(100));
        assert_eq!(calc("2×50−").crowns(), Some(100));
        assert_eq!(calc("−").crowns(), Some(0));
        assert_eq!(calc("9999999×9999999").crowns(), None);
    }

    #[test]
    fn edits() {
        assert_eq!(calc("100+−").expr, "100-");
        assert_eq!(calc("+×100").expr, "100");
        assert_eq!(calc("−+").expr, "");
        assert_eq!(calc("012345678").expr, "1234567");
        assert_eq!(calc("800+2×150").display(), "800 + 2 × 150");
        assert_eq!(calc("−50").display(), "");
        assert_eq!(calc("100+").display(), "100 +");
    }
}
