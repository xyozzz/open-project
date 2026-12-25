//! The text format inside IFC files: numbered lines such as `#12=IFCWALL('3a',$,#5,(1.,2.));`

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    None,
    Ref(u32),
    Number(f64),
    Text(String),
    /// Also for .T. and .F.
    Word(String),
    List(Vec<Value>),
    /// A value that says what kind it is, such as IFCPARAMETERVALUE(90.).
    Typed(String, Vec<Value>),
}

pub struct Entity {
    pub kind: String,
    pub values: Vec<Value>,
}

pub type File = HashMap<u32, Entity>;

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

/// Lists inside lists inside lists: more than this is a damaged file.
const DEEPEST: usize = 40;

impl Reader<'_> {
    fn peek(&mut self) -> Option<u8> {
        loop {
            match *self.text.get(self.at)? {
                b' ' | b'\t' | b'\r' | b'\n' => self.at += 1,
                b'/' if self.text.get(self.at + 1) == Some(&b'*') => {
                    let rest = &self.text[self.at + 2..];
                    let end = rest.windows(2).position(|w| w == b"*/")?;
                    self.at += end + 4;
                }
                c => return Some(c),
            }
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        let there = self.peek() == Some(c);
        self.at += there as usize;
        there
    }
    fn take(&mut self, wanted: impl Fn(u8) -> bool) -> &str {
        let from = self.at;
        while self.text.get(self.at).is_some_and(|c| wanted(*c)) {
            self.at += 1;
        }
        std::str::from_utf8(&self.text[from..self.at]).unwrap_or_default()
    }

    fn list(&mut self, depth: usize) -> Option<Vec<Value>> {
        if depth > DEEPEST || !self.eat(b'(') {
            return None;
        }
        let mut values = vec![];
        if self.eat(b')') {
            return Some(values);
        }
        loop {
            values.push(self.value(depth)?);
            if self.eat(b')') {
                return Some(values);
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        Some(match self.peek()? {
            b'$' | b'*' => {
                self.at += 1;
                Value::None
            }
            b'#' => {
                self.at += 1;
                Value::Ref(self.take(|c| c.is_ascii_digit()).parse().ok()?)
            }
            b'(' => Value::List(self.list(depth + 1)?),
            b'\'' => Value::Text(self.quoted()?),
            b'"' => {
                self.at += 1;
                self.take(|c| c != b'"');
                self.at += 1;
                Value::None
            }
            b'.' => {
                self.at += 1;
                let word = self.take(|c| c != b'.' && c != b',' && c != b')').to_owned();
                self.at += 1;
                Value::Word(word)
            }
            c if c.is_ascii_digit() || c == b'-' || c == b'+' => {
                let text = self.take(|c| c.is_ascii_digit() || b"+-.eE".contains(&c));
                Value::Number(text.trim_end_matches('.').parse().ok().filter(|n: &f64| n.is_finite())?)
            }
            c if c.is_ascii_alphabetic() => {
                let kind = self.take(|c| c.is_ascii_alphanumeric() || c == b'_').to_uppercase();
                Value::Typed(kind, self.list(depth + 1)?)
            }
            _ => return None,
        })
    }

    fn quoted(&mut self) -> Option<String> {
        self.at += 1;
        let mut raw = vec![];
        loop {
            let c = *self.text.get(self.at)?;
            self.at += 1;
            if c == b'\'' {
                if self.text.get(self.at) != Some(&b'\'') {
                    return Some(letters(&raw));
                }
                self.at += 1;
            }
            raw.push(c);
        }
    }
}

/// Turns codes such as \X2\0411\X0\ into the letters they stand for.
fn letters(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    if !text.contains('\\') {
        return text.into_owned();
    }
    let mut out = String::new();
    let mut rest = &*text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let hex = |t: Option<&str>| u32::from_str_radix(t?, 16).ok();
        if let Some(end) = rest.strip_prefix("\\X2\\").and_then(|r| r.find("\\X0\\")) {
            let codes = rest.as_bytes()[4..4 + end].chunks(4);
            let units: Vec<u16> =
                codes.filter_map(|c| hex(std::str::from_utf8(c).ok()).map(|n| n as u16)).collect();
            out.push_str(&String::from_utf16_lossy(&units));
            rest = &rest[4 + end + 4..];
        } else if let Some(end) = rest.strip_prefix("\\X4\\").and_then(|r| r.find("\\X0\\")) {
            let codes = rest.as_bytes()[4..4 + end].chunks(8);
            out.extend(codes.filter_map(|c| hex(std::str::from_utf8(c).ok()).and_then(char::from_u32)));
            rest = &rest[4 + end + 4..];
        } else if rest.starts_with("\\X\\") {
            out.extend(hex(rest.get(3..5)).and_then(char::from_u32));
            rest = rest.get(5..).unwrap_or_default();
        } else if rest.starts_with("\\S\\") {
            let next = rest[3..].chars().next();
            out.extend(next.and_then(|c| char::from_u32(c as u32 + 128)));
            rest = &rest[3 + next.map_or(0, char::len_utf8)..];
        } else {
            let skip = if rest.starts_with("\\\\") { 2 } else { 1 };
            out.push('\\');
            rest = &rest[skip..];
        }
    }
    out + rest
}

pub fn read(text: &[u8]) -> Result<File, String> {
    if !text.iter().take(200).copied().collect::<Vec<u8>>().windows(9).any(|w| w == b"ISO-10303") {
        return Err("it is not an IFC file".into());
    }
    let start = text.windows(5).position(|w| w == b"DATA;").ok_or("it has no data in it")?;
    let mut r = Reader { text, at: start + 5 };
    let mut file = File::new();
    while let Some(c) = r.peek() {
        if c != b'#' {
            break; // ENDSEC
        }
        r.at += 1;
        let id = r.take(|c| c.is_ascii_digit()).parse::<u32>().ok();
        let entity = (|| {
            if !r.eat(b'=') {
                return None;
            }
            r.peek()?;
            let kind = r.take(|c| c.is_ascii_alphanumeric() || c == b'_').to_uppercase();
            let values = r.list(0)?;
            r.eat(b';').then_some(Entity { kind, values })
        })();
        match (id, entity) {
            (Some(id), Some(entity)) => {
                file.insert(id, entity);
            }
            // Skip a line that makes no sense and carry on with the next.
            _ => {
                r.take(|c| c != b';');
                r.at += 1;
            }
        }
    }
    if file.is_empty() { Err("it has no data in it".into()) } else { Ok(file) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_letters() {
        let text = b"ISO-10303-21;HEADER;ENDSEC;DATA;\n#1= IFCWALL('it''s',$,#2,(1.,-2.5E-1,3),.T.,IFCREAL(4.));\n#2=broken((;\n/* a note */#3=IFCX('\\X2\\04110042\\X0\\ \\X\\E9 \\S\\i a\\\\b',*);ENDSEC;";
        let file = read(text).unwrap();
        use Value::*;
        assert_eq!(file[&1].values, [
            Text("it's".into()), None, Ref(2),
            List(vec![Number(1.0), Number(-0.25), Number(3.0)]),
            Word("T".into()), Typed("IFCREAL".into(), vec![Number(4.0)]),
        ]);
        assert_eq!(file[&3].values[0], Text("БB é é a\\b".into()));
        assert_eq!(file.len(), 2);
        assert!(read(b"hello").is_err() && read(b"ISO-10303-21;DATA;ENDSEC;").is_err());
    }
}
