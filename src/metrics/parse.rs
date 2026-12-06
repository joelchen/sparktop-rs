//! Zero-dependency Prometheus text exposition format parser.

use std::collections::HashMap;
use std::io::{self, BufRead, Cursor};

/// One line of the Prometheus text exposition format.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sample {
    pub labels: HashMap<String, String>,
    pub value: f64,
}

/// Maps a metric name to all of its samples in a single scrape.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Family(pub HashMap<String, Vec<Sample>>);

impl Family {
    /// Creates an empty `Family`.
    pub fn new() -> Self {
        Self(HashMap::new())
    }

    /// Returns the slice of samples for `name`.
    pub fn samples(&self, name: &str) -> &[Sample] {
        self.0.get(name).map_or(&[], Vec::as_slice)
    }

    /// Returns the value of the first sample of `name`, if any.
    pub fn first(&self, name: &str) -> Option<f64> {
        self.0.get(name)?.first().map(|s| s.value)
    }

    /// Sums every finite sample of `name`.
    pub fn sum(&self, name: &str) -> f64 {
        let mut total = 0.0;
        for s in self.samples(name) {
            if is_finite(s.value) {
                total += s.value;
            }
        }
        total
    }

    /// Sums every finite sample of `name` whose labels satisfy `pred`.
    pub fn sum_where<F>(&self, name: &str, pred: F) -> f64
    where
        F: Fn(&HashMap<String, String>) -> bool,
    {
        let mut total = 0.0;
        for s in self.samples(name) {
            if is_finite(s.value) && pred(&s.labels) {
                total += s.value;
            }
        }
        total
    }
}

/// Returns `true` if `v` is neither `NaN` nor infinite.
pub const fn is_finite(v: f64) -> bool {
    v.is_finite()
}

/// Parses a Prometheus text-format `/metrics` body from a `BufRead` stream.
pub fn parse_text<R: BufRead>(reader: R) -> io::Result<Family> {
    let mut fam = Family::new();
    for line_res in reader.lines() {
        let raw_line = line_res?;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((name, sample)) = parse_line(line) {
            fam.0.entry(name).or_default().push(sample);
        }
    }
    Ok(fam)
}

/// Parses a Prometheus text-format `/metrics` string slice.
pub fn parse_str(text: &str) -> io::Result<Family> {
    parse_text(Cursor::new(text.as_bytes()))
}

/// Parses a single metric exposition line into `(metric_name, Sample)`.
pub fn parse_line(line: &str) -> Option<(String, Sample)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && is_name_byte(bytes[i]) {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    let name = line[..i].to_string();
    let mut rest = &line[i..];
    let mut labels = HashMap::new();
    if rest.starts_with('{') {
        rest = parse_labels(rest, &mut labels);
    }
    rest = rest.trim_start_matches([' ', '\t']);
    if rest.is_empty() {
        return None;
    }
    let val_str = rest.find([' ', '\t']).map_or(rest, |idx| &rest[..idx]);
    let value = parse_float(val_str)?;
    Some((name, Sample { labels, value }))
}

/// Consumes a `"{...}"` section starting at `s.as_bytes()[0] == b'{'` and returns
/// the remainder of the line after the closing `'}'`.
pub fn parse_labels<'a>(s: &'a str, out: &mut HashMap<String, String>) -> &'a str {
    let bytes = s.as_bytes();
    let mut i = 1; // skip '{'
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b',' || bytes[i] == b'\t') {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'}' {
            return &s[i + 1..];
        }
        let start = i;
        while i < bytes.len() && is_name_byte(bytes[i]) {
            i += 1;
        }
        let key = String::from_utf8_lossy(&bytes[start..i]).into_owned();
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            return &s[i..];
        }
        i += 1;
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'"' {
            return &s[i..];
        }
        i += 1;
        let mut val_buf = Vec::new();
        while i < bytes.len() {
            let c = bytes[i];
            if c == b'\\' && i + 1 < bytes.len() {
                i += 1;
                match bytes[i] {
                    b'n' => val_buf.push(b'\n'),
                    b't' => val_buf.push(b'\t'),
                    b'"' => val_buf.push(b'"'),
                    b'\\' => val_buf.push(b'\\'),
                    other => {
                        val_buf.push(b'\\');
                        val_buf.push(other);
                    }
                }
                i += 1;
                continue;
            }
            if c == b'"' {
                i += 1;
                break;
            }
            val_buf.push(c);
            i += 1;
        }
        if !key.is_empty() {
            out.insert(key, String::from_utf8_lossy(&val_buf).into_owned());
        }
    }
    ""
}

const fn is_name_byte(b: u8) -> bool {
    b == b'_' || b == b':' || b.is_ascii_alphanumeric()
}

fn parse_float(s: &str) -> Option<f64> {
    match s {
        "+Inf" | "Inf" => Some(f64::INFINITY),
        "-Inf" => Some(f64::NEG_INFINITY),
        "NaN" => Some(f64::NAN),
        _ => s.parse::<f64>().ok(),
    }
}
