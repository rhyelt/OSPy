use std::fmt::Write;

/// A build error tied to a place in a Python file.
pub struct Error {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub kind: &'static str,
    pub msg: String,
    pub text: String,
}

impl Error {
    pub fn at(file: &str, src: &str, offset: usize, kind: &'static str, msg: impl Into<String>) -> Error {
        let offset = offset.min(src.len());
        let start = src[..offset].rfind('\n').map_or(0, |i| i + 1);
        let end = src[offset..].find('\n').map_or(src.len(), |i| offset + i);
        Error {
            file: file.to_string(),
            line: line_of(src, offset),
            col: src[start..offset].chars().count() + 1,
            kind,
            msg: msg.into(),
            text: src[start..end].trim_end().to_string(),
        }
    }

    /// An error that is about the project as a whole, not a line.
    pub fn plain(file: &str, kind: &'static str, msg: impl Into<String>) -> Error {
        Error { file: file.to_string(), line: 0, col: 0, kind, msg: msg.into(), text: String::new() }
    }

    pub fn render(&self) -> String {
        let mut s = String::new();
        if self.line == 0 {
            let _ = write!(s, "{}: {}: {}", self.file, self.kind, self.msg);
        } else {
            let _ = write!(s, "{}:{}:{}: {}: {}", self.file, self.line, self.col, self.kind, self.msg);
            let pad: String = self.text.chars().take(self.col - 1).map(|c| if c == '\t' { '\t' } else { ' ' }).collect();
            let _ = write!(s, "\n    {}\n    {}^", self.text, pad);
        }
        s
    }
}

pub fn line_of(src: &str, offset: usize) -> usize {
    src[..offset.min(src.len())].matches('\n').count() + 1
}

pub type Result<T> = std::result::Result<T, Box<Error>>;
