//! Fabric's own YAML reader: YAML 1.2 read into a tree of values, each with its line and column, with nothing but
//! the standard library. It reads block and flow collections, every scalar style (plain, quoted, literal `|` and
//! folded `>`), anchors and aliases, tags of the core schema, comments, directives and several documents in one file.
//!
//! Aliases are copied in where they're used, so a file of aliases of aliases could ask for more than a computer holds:
//! [`Options::most_nodes`] stops one at a limit, and [`Options::most_depth`] stops collections nested without end.
//!
//! ```
//! let doc = fabric_yaml::load("name: Rust\nfile_extensions: [rs]\n").unwrap();
//! assert_eq!(doc["name"].as_str(), Some("Rust"));
//! assert_eq!(doc["file_extensions"][0].as_str(), Some("rs"));
//! ```

mod parse;
mod scalar;

use std::fmt;

/// A value read, and where it starts (lines and columns counted from 1).
#[derive(Debug, Clone, PartialEq)]
pub struct Yaml {
    pub value: Value,
    pub line: usize,
    pub column: usize,
}

/// What a YAML node holds.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Seq(Vec<Yaml>),
    /// A mapping's pairs, in the order written.
    Map(Vec<(Yaml, Yaml)>),
}

/// The null that indexing gives for what isn't there.
static NULL: Yaml = Yaml { value: Value::Null, line: 0, column: 0 };

impl Yaml {
    pub fn is_null(&self) -> bool {
        self.value == Value::Null
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.value {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self.value {
            Value::Int(i) => Some(i),
            _ => None,
        }
    }

    /// A number as a float, a whole one too.
    pub fn as_f64(&self) -> Option<f64> {
        match self.value {
            Value::Float(f) => Some(f),
            Value::Int(i) => Some(i as f64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self.value {
            Value::Bool(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_seq(&self) -> Option<&[Yaml]> {
        match &self.value {
            Value::Seq(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&[(Yaml, Yaml)]> {
        match &self.value {
            Value::Map(pairs) => Some(pairs),
            _ => None,
        }
    }

    /// A mapping's value for the text key `key` (the first, when it's written twice).
    pub fn get(&self, key: &str) -> Option<&Yaml> {
        self.as_map()?.iter().find(|(k, _)| k.as_str() == Some(key)).map(|(_, v)| v)
    }

    /// A scalar as text, as it would be written plainly: a string as it is, a number or bool as its text, null as
    /// `null`. None for a collection.
    pub fn to_text(&self) -> Option<String> {
        Some(match &self.value {
            Value::Null => String::from("null"),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => scalar::float_text(*f),
            Value::Str(s) => s.clone(),
            Value::Seq(_) | Value::Map(_) => return None,
        })
    }
}

impl std::ops::Index<&str> for Yaml {
    type Output = Yaml;

    /// A mapping's value for `key`, or null when there's none.
    fn index(&self, key: &str) -> &Yaml {
        self.get(key).unwrap_or(&NULL)
    }
}

impl std::ops::Index<usize> for Yaml {
    type Output = Yaml;

    /// A sequence's item, or null when there's none.
    fn index(&self, at: usize) -> &Yaml {
        self.as_seq().and_then(|items| items.get(at)).unwrap_or(&NULL)
    }
}

/// How much a document may come to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// The most values the documents may hold once their aliases are copied in.
    pub most_nodes: u64,
    /// How deep collections may be inside each other.
    pub most_depth: usize,
}

impl Default for Options {
    fn default() -> Options {
        Options { most_nodes: 2_000_000, most_depth: 200 }
    }
}

/// Why a text couldn't be read, and where (lines and columns counted from 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "line {}, column {}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for Error {}

/// The first document in `text` (null when it holds none).
pub fn load(text: &str) -> Result<Yaml, Error> {
    load_with(text, Options::default())
}

/// The first document in `text`, read within `options`.
pub fn load_with(text: &str, options: Options) -> Result<Yaml, Error> {
    Ok(load_all_with(text, options)?.into_iter().next().unwrap_or_else(|| NULL.clone()))
}

/// Every document in `text`.
pub fn load_all(text: &str) -> Result<Vec<Yaml>, Error> {
    load_all_with(text, Options::default())
}

/// Every document in `text`, read within `options` (the limits count over all of them).
pub fn load_all_with(text: &str, options: Options) -> Result<Vec<Yaml>, Error> {
    parse::Parser::new(text, options).documents()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_by_key_and_index_and_missing_ones_are_null() {
        let doc = load("a: [1, two, 3.5, true, ~]\nb: {c: d}\n").unwrap();
        assert_eq!(doc["a"][0].as_i64(), Some(1));
        assert_eq!(doc["a"][1].as_str(), Some("two"));
        assert_eq!(doc["a"][2].as_f64(), Some(3.5));
        assert_eq!(doc["a"][3].as_bool(), Some(true));
        assert!(doc["a"][4].is_null());
        assert_eq!(doc["b"]["c"].as_str(), Some("d"));
        assert!(doc["nope"]["deeper"][3].is_null());
        assert_eq!(doc["a"][2].to_text().as_deref(), Some("3.5"));
        assert_eq!((doc["b"].line, doc["b"].column), (2, 4));
    }

    #[test]
    fn errors_say_where_they_are() {
        let err = load("a: 1\nb: [1, 2\n").unwrap_err();
        assert!(err.line >= 2, "{err}");
        assert!(err.to_string().starts_with("line "), "{err}");
        assert!(load("").unwrap().is_null());
    }
}
