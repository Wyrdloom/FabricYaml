//! The reader: YAML's block structure by columns, flow collections by their brackets, and scalars in each of their
//! styles. Between a block collection's entries the reader stands at the start of a line, so every entry starts from
//! the same place whatever came before it (a block scalar's last line, a quoted scalar over several lines).

use crate::{Error, Options, Value, Yaml, scalar};
use std::collections::HashMap;

pub struct Parser {
    chars: Vec<char>,
    pos: usize,
    line_starts: Vec<usize>,
    options: Options,
    /// Values made so far, aliases counted as the size of what they copy.
    nodes: u64,
    /// Each anchor's value and its size.
    anchors: HashMap<String, (Yaml, Size)>,
    /// Bytes copied for anchors and aliases so far.
    copied: usize,
}

/// The most bytes anchors and aliases copy: a long text or a big list copied many times over is few values and little
/// to read, but more than any computer's memory.
const MOST_COPIED: usize = 256 * 1024 * 1024;

/// What a value comes to: how many values, how deep they nest, and about how many bytes they take.
#[derive(Clone, Copy, Default)]
struct Size {
    nodes: u64,
    depth: usize,
    bytes: usize,
}

/// A value's depth and bytes. (As deep as the most depth at most, which the reader itself nests as deep as)
fn measure(yaml: &Yaml) -> (usize, usize) {
    let own = std::mem::size_of::<Yaml>();
    match &yaml.value {
        Value::Str(text) => (0, own + text.len()),
        Value::Seq(items) => items.iter().map(measure).fold((1, own), |(depth, bytes), (d, b)| (depth.max(d + 1), bytes + b)),
        Value::Map(entries) => entries.iter().flat_map(|(k, v)| [measure(k), measure(v)]).fold((1, own), |(depth, bytes), (d, b)| (depth.max(d + 1), bytes + b)),
        _ => (0, own),
    }
}

/// A scalar's text, and whether it was written plainly (then null, bools and numbers are read from it).
type ScalarText = (String, bool);

fn blank(c: Option<char>) -> bool {
    matches!(c, None | Some(' ' | '\t' | '\n'))
}

fn flow_indicator(c: Option<char>) -> bool {
    matches!(c, Some(',' | '[' | ']' | '{' | '}'))
}

#[derive(Clone, Copy, PartialEq)]
enum Chomp {
    Strip,
    Clip,
    Keep,
}

impl Parser {
    pub fn new(text: &str, options: Options) -> Parser {
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text).replace("\r\n", "\n").replace('\r', "\n");
        let chars: Vec<char> = text.chars().collect();
        let mut line_starts = vec![0];
        line_starts.extend(chars.iter().enumerate().filter(|(_, c)| **c == '\n').map(|(i, _)| i + 1));
        Parser { chars, pos: 0, line_starts, options, nodes: 0, anchors: HashMap::new(), copied: 0 }
    }

    // ---- Where the reader is ----

    fn ch(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn at(&self, i: usize) -> Option<char> {
        self.chars.get(i).copied()
    }

    fn line_col(&self, pos: usize) -> (usize, usize) {
        let line = match self.line_starts.binary_search(&pos) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        (line + 1, pos - self.line_starts[line] + 1)
    }

    /// The column the reader is at, from 0.
    fn col(&self) -> usize {
        self.line_col(self.pos).1 - 1
    }

    fn error_at(&self, pos: usize, message: impl Into<String>) -> Error {
        let (line, column) = self.line_col(pos.min(self.chars.len()));
        Error { message: message.into(), line, column }
    }

    fn error(&self, message: impl Into<String>) -> Error {
        self.error_at(self.pos, message)
    }

    fn skip_space(&mut self) {
        while matches!(self.ch(), Some(' ' | '\t')) {
            self.pos += 1;
        }
    }

    /// Past the rest of this line, which may hold only spaces and a comment, and its line break.
    fn end_line(&mut self) -> Result<(), Error> {
        self.skip_space();
        if self.ch() == Some('#') {
            while !matches!(self.ch(), None | Some('\n')) {
                self.pos += 1;
            }
        }
        match self.ch() {
            None => Ok(()),
            Some('\n') => {
                self.pos += 1;
                Ok(())
            }
            Some(_) => Err(self.error("there's more on this line after its value")),
        }
    }

    /// From a line's start, the next line holding more than spaces and a comment: its indent, the reader left at its
    /// start. None at the end of the text.
    fn next_content(&mut self) -> Result<Option<usize>, Error> {
        loop {
            if self.pos >= self.chars.len() {
                return Ok(None);
            }
            let start = self.pos;
            let mut i = start;
            while self.at(i) == Some(' ') {
                i += 1;
            }
            let mut j = i;
            while matches!(self.at(j), Some(' ' | '\t')) {
                j += 1;
            }
            match self.at(j) {
                None => {
                    self.pos = j;
                    return Ok(None);
                }
                Some('\n') => self.pos = j + 1,
                Some('#') => {
                    while !matches!(self.at(j), None | Some('\n')) {
                        j += 1;
                    }
                    self.pos = (j + 1).min(self.chars.len());
                }
                Some(_) if j > i => return Err(self.error_at(i, "a tab indents this line (YAML indents with spaces)")),
                Some(_) => return Ok(Some(i - start)),
            }
        }
    }

    /// After a value: past the rest of its line (when it ended inside one), to the next line with content.
    fn after_node(&mut self) -> Result<Option<usize>, Error> {
        if self.col() != 0 || self.pos >= self.chars.len() {
            self.end_line()?;
        }
        self.next_content()
    }

    /// Whether the line starting at `pos` starts with a document's `---` or `...`.
    fn doc_marker_at(&self, pos: usize) -> bool {
        let three: String = self.chars.iter().skip(pos).take(3).collect();
        (three == "---" || three == "...") && blank(self.at(pos + 3))
    }

    fn dash_at(&self, i: usize) -> bool {
        self.at(i) == Some('-') && blank(self.at(i + 1))
    }

    // ---- Values made ----

    fn count(&mut self, n: u64) -> Result<(), Error> {
        self.nodes = self.nodes.saturating_add(n);
        if self.nodes > self.options.most_nodes {
            return Err(self.error(format!("it comes to more than {} values once its aliases are copied in", self.options.most_nodes)));
        }
        Ok(())
    }

    fn node(&mut self, value: Value, start: usize) -> Result<Yaml, Error> {
        self.count(1)?;
        let (line, column) = self.line_col(start);
        Ok(Yaml { value, line, column })
    }

    fn scalar(&mut self, (text, plain): ScalarText, tag: Option<&str>, start: usize) -> Result<Yaml, Error> {
        let value = match tag {
            Some(tag) => scalar::tagged(tag, &text, plain).ok_or_else(|| self.error_at(start, format!("'{text}' isn't what its tag {tag} says")))?,
            None if plain => scalar::resolve(&text),
            None => Value::Str(text),
        };
        self.node(value, start)
    }

    fn check_depth(&self, depth: usize) -> Result<(), Error> {
        if depth > self.options.most_depth {
            return Err(self.error(format!("collections are nested deeper than {}", self.options.most_depth)));
        }
        Ok(())
    }

    /// An anchor's or alias's name, read after its `&` or `*`.
    fn name(&mut self) -> Result<String, Error> {
        let from = self.pos;
        while !blank(self.ch()) && !flow_indicator(self.ch()) {
            self.pos += 1;
        }
        if self.pos == from {
            return Err(self.error("an anchor or alias needs a name"));
        }
        Ok(self.chars[from..self.pos].iter().collect())
    }

    fn copy(&mut self, bytes: usize) -> Result<(), Error> {
        self.copied = self.copied.saturating_add(bytes);
        if self.copied > MOST_COPIED {
            return Err(self.error(format!("its anchors and aliases copy more than {} MB", MOST_COPIED / (1024 * 1024))));
        }
        Ok(())
    }

    fn alias(&mut self, depth: usize) -> Result<Yaml, Error> {
        let start = self.pos;
        self.pos += 1;
        let name = self.name()?;
        let Some(size) = self.anchors.get(&name).map(|(_, size)| *size) else {
            return Err(self.error_at(start, format!("*{name} names no anchor before it")));
        };
        self.count(size.nodes)?;
        self.check_depth(depth + size.depth)?;
        self.copy(size.bytes)?;
        let value = self.anchors[&name].0.clone();
        let (line, column) = self.line_col(start);
        Ok(Yaml { line, column, ..value })
    }

    /// A node's anchor and tag, read before it.
    fn properties(&mut self, flow: bool) -> Result<(Option<String>, Option<String>), Error> {
        let (mut anchor, mut tag) = (None, None);
        loop {
            match self.ch() {
                Some('&') => {
                    self.pos += 1;
                    anchor = Some(self.name()?);
                }
                Some('!') => {
                    let from = self.pos;
                    while !blank(self.ch()) && !(flow && flow_indicator(self.ch())) {
                        self.pos += 1;
                    }
                    tag = Some(self.chars[from..self.pos].iter().collect());
                }
                _ => return Ok((anchor, tag)),
            }
            if flow {
                self.skip_flow_space()?;
            } else {
                self.skip_space();
            }
        }
    }

    fn keep_anchor(&mut self, anchor: Option<String>, node: &Yaml, before: u64) -> Result<(), Error> {
        if let Some(name) = anchor {
            let (depth, bytes) = measure(node);
            self.copy(bytes)?;
            self.anchors.insert(name, (node.clone(), Size { nodes: self.nodes - before, depth, bytes }));
        }
        Ok(())
    }

    // ---- Documents ----

    pub fn documents(&mut self) -> Result<Vec<Yaml>, Error> {
        let mut docs = Vec::new();
        while let Some(indent) = self.next_content()? {
            if indent == 0 && self.ch() == Some('%') {
                // (A directive, `%YAML 1.2` or `%TAG`: nothing it says changes what's read)
                while !matches!(self.ch(), None | Some('\n')) {
                    self.pos += 1;
                }
                self.end_line()?;
                continue;
            }
            if indent == 0 && self.doc_marker_at(self.pos) && self.ch() == Some('.') {
                self.pos += 3;
                self.end_line()?;
                continue;
            }
            if indent == 0 && self.doc_marker_at(self.pos) {
                self.pos += 3;
            }
            self.anchors.clear();
            let doc = self.block_node(-1, 0, false)?;
            docs.push(doc);
            match self.after_node()? {
                None => break,
                Some(0) if self.doc_marker_at(self.pos) => {}
                Some(indent) => return Err(self.error_at(self.pos + indent, "there's more after the document's value, at an indent that belongs to nothing")),
            }
        }
        Ok(docs)
    }

    // ---- Block structure ----

    /// A node in a block, its content starting on this line or on lines indented past `parent` (or, `seq_ok`, a list
    /// at `parent`'s own indent, as a mapping's value may be written).
    fn block_node(&mut self, parent: isize, depth: usize, seq_ok: bool) -> Result<Yaml, Error> {
        self.check_depth(depth)?;
        self.skip_space();
        let mut anchor = None;
        let mut tag = None;
        let before = self.nodes;
        loop {
            if matches!(self.ch(), None | Some('\n' | '#')) {
                // (Nothing more on this line: the node is on the lines below, or it's empty)
                let start = self.pos;
                self.end_line()?;
                let below = self.next_content()?;
                let goes_on = below.is_some_and(|indent| {
                    let at = self.pos + indent;
                    !self.doc_marker_at(self.pos) && ((indent as isize) > parent || (seq_ok && indent as isize == parent && self.dash_at(at)))
                });
                if !goes_on {
                    let node = self.scalar((String::new(), true), tag.as_deref(), start)?;
                    self.keep_anchor(anchor, &node, before)?;
                    return Ok(node);
                }
                self.pos += below.unwrap_or(0);
                continue;
            }
            if matches!(self.ch(), Some('&' | '!')) {
                let (a, t) = self.properties(false)?;
                anchor = a.or(anchor);
                tag = t.or(tag);
                continue;
            }
            break;
        }
        let start = self.pos;
        let col = self.col();
        let c = self.ch();
        let node = match c {
            Some('*') => self.alias(depth)?,
            Some('-') if blank(self.at(self.pos + 1)) => {
                let value = self.block_seq(col, depth)?;
                self.node(value, start)?
            }
            Some('?') if blank(self.at(self.pos + 1)) => {
                let value = self.block_map(col, depth)?;
                self.node(value, start)?
            }
            Some('|' | '>') => {
                let text = self.block_scalar(parent)?;
                self.scalar((text, false), tag.as_deref(), start)?
            }
            _ if self.key_ahead() => {
                let value = self.block_map(col, depth)?;
                self.node(value, start)?
            }
            Some('[' | '{') => self.flow_node(depth)?,
            Some('"' | '\'') => {
                let text = self.quoted()?;
                self.scalar((text, false), tag.as_deref(), start)?
            }
            _ => {
                let text = self.plain_block(parent)?;
                self.scalar((text, true), tag.as_deref(), start)?
            }
        };
        self.keep_anchor(anchor, &node, before)?;
        Ok(node)
    }

    /// Whether the next entry of a block collection at `col` follows, given the next content line's indent: the
    /// reader then stands at it. None when the collection has ended.
    fn next_entry(&mut self, col: usize, below: Option<usize>, what: &str) -> Result<bool, Error> {
        let Some(indent) = below else { return Ok(false) };
        if self.doc_marker_at(self.pos) || indent < col {
            return Ok(false);
        }
        if indent > col {
            return Err(self.error_at(self.pos + indent, format!("this line is indented past the {what} above it")));
        }
        Ok(true)
    }

    fn block_seq(&mut self, col: usize, depth: usize) -> Result<Value, Error> {
        let mut items = Vec::new();
        loop {
            self.pos += 1;
            items.push(self.block_node(col as isize, depth + 1, false)?);
            let below = self.after_node()?;
            // (A list as a mapping's value at the key's own indent ends at the next key)
            if !below.is_some_and(|indent| indent == col && self.dash_at(self.pos + indent)) {
                if below.is_some_and(|indent| indent == col) {
                    return Ok(Value::Seq(items));
                }
                if self.next_entry(col, below, "list's items")? {
                    return Err(self.error_at(self.pos + col, "a list's item needs a - before it"));
                }
                return Ok(Value::Seq(items));
            }
            self.pos += col;
        }
    }

    fn block_map(&mut self, col: usize, depth: usize) -> Result<Value, Error> {
        let mut pairs = Vec::new();
        loop {
            if self.ch() == Some('?') && blank(self.at(self.pos + 1)) {
                self.pos += 1;
                let key = self.block_node(col as isize, depth + 1, false)?;
                let below = self.after_node()?;
                let has_value = below.is_some_and(|indent| indent == col && !self.doc_marker_at(self.pos) && self.at(self.pos + col) == Some(':') && blank(self.at(self.pos + col + 1)));
                if has_value {
                    self.pos += col + 1;
                    let value = self.block_node(col as isize, depth + 1, true)?;
                    pairs.push((key, value));
                    let below = self.after_node()?;
                    if !self.next_entry(col, below, "mapping's keys")? {
                        return Ok(Value::Map(pairs));
                    }
                } else {
                    let null = self.node(Value::Null, self.pos)?;
                    pairs.push((key, null));
                    if !self.next_entry(col, below, "mapping's keys")? {
                        return Ok(Value::Map(pairs));
                    }
                }
                self.pos += col;
                continue;
            }
            let key = self.implicit_key(depth)?;
            let value = self.block_node(col as isize, depth + 1, true)?;
            pairs.push((key, value));
            let below = self.after_node()?;
            if !self.next_entry(col, below, "mapping's keys")? {
                return Ok(Value::Map(pairs));
            }
            self.pos += col;
            if !self.key_ahead() && !(self.ch() == Some('?') && blank(self.at(self.pos + 1))) {
                return Err(self.error("a mapping's entry needs a key and a : after it"));
            }
        }
    }

    /// Whether a block mapping's key starts here: a scalar on this line followed by a `:` and a space or the line's
    /// end.
    fn key_ahead(&self) -> bool {
        let mut i = self.pos;
        match self.at(i) {
            Some(q @ ('"' | '\'')) => {
                i += 1;
                loop {
                    match self.at(i) {
                        None | Some('\n') => return false,
                        Some('\\') if q == '"' => i += 2,
                        Some(c) if c == q => {
                            if q == '\'' && self.at(i + 1) == Some('\'') {
                                i += 2;
                                continue;
                            }
                            i += 1;
                            break;
                        }
                        Some(_) => i += 1,
                    }
                }
                while matches!(self.at(i), Some(' ' | '\t')) {
                    i += 1;
                }
                self.at(i) == Some(':') && blank(self.at(i + 1))
            }
            Some('[' | '{' | '#' | '|' | '>' | '*' | '&' | '!' | '%' | '@' | '`') => false,
            _ => {
                let mut before = ' ';
                while let Some(c) = self.at(i) {
                    match c {
                        '\n' => return false,
                        '#' if before == ' ' || before == '\t' => return false,
                        ':' if blank(self.at(i + 1)) => return true,
                        _ => {}
                    }
                    before = c;
                    i += 1;
                }
                false
            }
        }
    }

    /// A block mapping's key and its `:`.
    fn implicit_key(&mut self, depth: usize) -> Result<Yaml, Error> {
        let start = self.pos;
        let (anchor, tag) = self.properties(false)?;
        let before = self.nodes;
        let key = match self.ch() {
            Some('"' | '\'') => {
                let text = self.quoted()?;
                self.scalar((text, false), tag.as_deref(), start)?
            }
            Some('*') => self.alias(depth + 1)?,
            Some('[' | '{') => self.flow_node(depth + 1)?,
            _ => {
                let from = self.pos;
                while !(self.ch() == Some(':') && blank(self.at(self.pos + 1))) {
                    if matches!(self.ch(), None | Some('\n')) {
                        return Err(self.error_at(start, "a mapping's key needs a : after it"));
                    }
                    self.pos += 1;
                }
                let text: String = self.chars[from..self.pos].iter().collect();
                self.scalar((text.trim_end().to_string(), true), tag.as_deref(), from)?
            }
        };
        self.keep_anchor(anchor, &key, before)?;
        self.skip_space();
        if self.ch() != Some(':') {
            return Err(self.error("a mapping's key needs a : after it"));
        }
        self.pos += 1;
        Ok(key)
    }

    // ---- Scalars ----

    /// One line of a plain scalar: to the line's end, a comment, or (`flow`) a flow collection's indicators, trailing
    /// spaces dropped.
    fn plain_line(&mut self, flow: bool) -> String {
        let from = self.pos;
        let mut before = ' ';
        while let Some(c) = self.ch() {
            let ends = match c {
                '\n' => true,
                '#' => before == ' ' || before == '\t',
                ':' => blank(self.at(self.pos + 1)) || (flow && flow_indicator(self.at(self.pos + 1))),
                ',' | '[' | ']' | '{' | '}' => flow,
                _ => false,
            };
            if ends {
                break;
            }
            before = c;
            self.pos += 1;
        }
        let mut end = self.pos;
        while end > from && matches!(self.chars[end - 1], ' ' | '\t') {
            end -= 1;
        }
        self.chars[from..end].iter().collect()
    }

    /// The next line holding more than spaces, from the line break at `pos`: how many empty lines come before it,
    /// where its content starts, and its indent.
    fn next_line_from(&self, pos: usize) -> Option<(usize, usize, usize)> {
        let mut p = pos + 1;
        let mut empties = 0;
        loop {
            let start = p;
            let mut i = p;
            while self.at(i) == Some(' ') {
                i += 1;
            }
            let mut j = i;
            while matches!(self.at(j), Some(' ' | '\t')) {
                j += 1;
            }
            match self.at(j) {
                None => return None,
                Some('\n') => {
                    empties += 1;
                    p = j + 1;
                }
                Some(_) => return Some((empties, j, i - start)),
            }
        }
    }

    /// A plain scalar in a block, over as many lines as are indented past `parent`, each line break a space (and
    /// empty lines line breaks).
    fn plain_block(&mut self, parent: isize) -> Result<String, Error> {
        let mut text = self.plain_line(false);
        while self.ch() == Some('\n') {
            let Some((empties, at, indent)) = self.next_line_from(self.pos) else { break };
            let line_start = self.line_starts[self.line_col(at).0 - 1];
            if (indent as isize) <= parent || self.at(at) == Some('#') || self.doc_marker_at(line_start) {
                break;
            }
            self.pos = at;
            let more = self.plain_line(false);
            if more.is_empty() {
                break;
            }
            fold(&mut text, empties, &more);
        }
        Ok(text)
    }

    /// A single- or double-quoted scalar, over as many lines as it takes.
    fn quoted(&mut self) -> Result<String, Error> {
        let start = self.pos;
        let q = self.ch().expect("a quote");
        self.pos += 1;
        let mut text = String::new();
        loop {
            match self.ch() {
                None => return Err(self.error_at(start, "the quoted text isn't closed")),
                Some(c) if c == q => {
                    if q == '\'' && self.at(self.pos + 1) == Some('\'') {
                        text.push('\'');
                        self.pos += 2;
                        continue;
                    }
                    self.pos += 1;
                    return Ok(text);
                }
                Some('\\') if q == '"' => {
                    let Some(e) = self.at(self.pos + 1) else { return Err(self.error_at(start, "the quoted text isn't closed")) };
                    if e == '\n' {
                        // (An escaped line break joins the lines with nothing between them)
                        self.pos += 2;
                        while matches!(self.ch(), Some(' ' | '\t')) {
                            self.pos += 1;
                        }
                        continue;
                    }
                    let digits = match e {
                        'x' => 2,
                        'u' => 4,
                        'U' => 8,
                        _ => 0,
                    };
                    let mut more = self.chars[self.pos + 2..].iter().copied();
                    let Some(c) = scalar::escape(e, &mut more) else {
                        return Err(self.error(format!("\\{e} isn't an escape YAML knows")));
                    };
                    text.push(c);
                    self.pos += 2 + digits;
                }
                Some('\n') => {
                    // (A line break folds to a space, empty lines to line breaks, and the spaces round it go)
                    while text.ends_with([' ', '\t']) {
                        text.pop();
                    }
                    let mut empties = 0;
                    self.pos += 1;
                    loop {
                        while matches!(self.ch(), Some(' ' | '\t')) {
                            self.pos += 1;
                        }
                        if self.ch() == Some('\n') {
                            empties += 1;
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    if self.col() == 0 && self.doc_marker_at(self.pos) {
                        return Err(self.error_at(start, "the quoted text isn't closed"));
                    }
                    if empties == 0 {
                        text.push(' ');
                    } else {
                        text.extend(std::iter::repeat_n('\n', empties));
                    }
                }
                Some(c) => {
                    text.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    /// A literal (`|`) or folded (`>`) scalar, read from its indicator: its lines indented past `parent`.
    fn block_scalar(&mut self, parent: isize) -> Result<String, Error> {
        let literal = self.ch() == Some('|');
        self.pos += 1;
        let mut chomp = Chomp::Clip;
        let mut explicit = None;
        for _ in 0..2 {
            match self.ch() {
                Some('-') => chomp = Chomp::Strip,
                Some('+') => chomp = Chomp::Keep,
                Some(d @ '1'..='9') => explicit = d.to_digit(10).map(|d| d as usize),
                _ => break,
            }
            self.pos += 1;
        }
        if !blank(self.ch()) && self.ch() != Some('#') {
            return Err(self.error("a block scalar's indicator is |, > or with -, + or an indent digit"));
        }
        self.end_line()?;
        let base = if parent < 0 { 0 } else { parent as usize };
        // (Its indent: as given, or its first line's that isn't empty)
        let indent = match explicit {
            Some(m) => base + m,
            None => {
                let mut p = self.pos;
                let mut found = None;
                while p < self.chars.len() {
                    let mut i = p;
                    while self.at(i) == Some(' ') {
                        i += 1;
                    }
                    match self.at(i) {
                        Some('\n') => p = i + 1,
                        None => break,
                        Some(_) => {
                            found = Some(i - p);
                            break;
                        }
                    }
                }
                match found {
                    Some(n) if n as isize > parent => n,
                    _ => usize::MAX,
                }
            }
        };
        let mut lines: Vec<Option<String>> = Vec::new();
        while self.pos < self.chars.len() {
            let start = self.pos;
            let mut i = start;
            while self.at(i) == Some(' ') && i - start < indent {
                i += 1;
            }
            let empty = {
                let mut j = i;
                while self.at(j) == Some(' ') {
                    j += 1;
                }
                matches!(self.at(j), None | Some('\n'))
            };
            if empty {
                lines.push(None);
                let mut j = i;
                while self.at(j) == Some(' ') {
                    j += 1;
                }
                self.pos = (j + 1).min(self.chars.len());
                continue;
            }
            if i - start < indent || (start == i && self.doc_marker_at(start)) {
                self.pos = start;
                break;
            }
            let mut end = i;
            while !matches!(self.at(end), None | Some('\n')) {
                end += 1;
            }
            lines.push(Some(self.chars[i..end].iter().collect()));
            self.pos = (end + 1).min(self.chars.len());
        }
        let trailing = lines.iter().rev().take_while(|l| l.is_none()).count();
        let content = &lines[..lines.len() - trailing];
        let mut out = String::new();
        if literal {
            for (n, line) in content.iter().enumerate() {
                if n > 0 {
                    out.push('\n');
                }
                out.push_str(line.as_deref().unwrap_or(""));
            }
        } else {
            let mut breaks = 0;
            let mut started = false;
            let mut prev_more = false;
            for line in content {
                let Some(line) = line else {
                    breaks += 1;
                    continue;
                };
                let more = line.starts_with([' ', '\t']);
                if started {
                    if breaks == 0 && !more && !prev_more {
                        out.push(' ');
                    } else {
                        if more || prev_more {
                            out.push('\n');
                        }
                        out.extend(std::iter::repeat_n('\n', breaks));
                        if breaks == 0 && !(more || prev_more) {
                            out.push('\n');
                        }
                    }
                } else {
                    out.extend(std::iter::repeat_n('\n', breaks));
                }
                out.push_str(line);
                breaks = 0;
                started = true;
                prev_more = more;
            }
        }
        let has_content = !content.is_empty();
        match chomp {
            Chomp::Strip => {}
            Chomp::Clip if has_content => out.push('\n'),
            Chomp::Clip => {}
            Chomp::Keep => {
                if has_content {
                    out.push('\n');
                }
                out.extend(std::iter::repeat_n('\n', trailing));
            }
        }
        Ok(out)
    }

    // ---- Flow collections ----

    /// Past spaces, line breaks and comments inside a flow collection.
    fn skip_flow_space(&mut self) -> Result<(), Error> {
        loop {
            match self.ch() {
                Some(' ' | '\t' | '\n') => self.pos += 1,
                Some('#') if self.pos == 0 || blank(self.at(self.pos - 1)) => {
                    while !matches!(self.ch(), None | Some('\n')) {
                        self.pos += 1;
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn flow_node(&mut self, depth: usize) -> Result<Yaml, Error> {
        self.check_depth(depth)?;
        self.skip_flow_space()?;
        let start = self.pos;
        let (anchor, tag) = self.properties(true)?;
        let before = self.nodes;
        let at = self.pos;
        let node = match self.ch() {
            Some('*') => self.alias(depth)?,
            Some('[') => {
                let value = self.flow_seq(depth)?;
                self.node(value, at)?
            }
            Some('{') => {
                let value = self.flow_map(depth)?;
                self.node(value, at)?
            }
            Some('"' | '\'') => {
                let text = self.quoted()?;
                self.scalar((text, false), tag.as_deref(), at)?
            }
            None => return Err(self.error_at(start, "the text ends inside a [...] or {...}")),
            Some(',' | ']' | '}') => self.scalar((String::new(), true), tag.as_deref(), at)?,
            Some(_) => {
                let mut text = self.plain_line(true);
                while self.ch() == Some('\n') {
                    let Some((empties, next, _)) = self.next_line_from(self.pos) else { break };
                    if matches!(self.at(next), Some(',' | ']' | '}' | '#' | ':')) {
                        break;
                    }
                    self.pos = next;
                    let more = self.plain_line(true);
                    fold(&mut text, empties, &more);
                }
                self.scalar((text, true), tag.as_deref(), at)?
            }
        };
        self.keep_anchor(anchor, &node, before)?;
        Ok(node)
    }

    /// Whether a flow entry's `:` is here (then the reader is past it).
    fn flow_colon(&mut self) -> Result<bool, Error> {
        self.skip_flow_space()?;
        if self.ch() == Some(':') && (blank(self.at(self.pos + 1)) || flow_indicator(self.at(self.pos + 1)) || matches!(self.at(self.pos - 1), Some('"' | '\'' | ']' | '}'))) {
            self.pos += 1;
            return Ok(true);
        }
        Ok(false)
    }

    /// A flow entry's value after its `:` (null when there's none).
    fn flow_value(&mut self, depth: usize) -> Result<Yaml, Error> {
        self.skip_flow_space()?;
        if matches!(self.ch(), Some(',' | ']' | '}')) {
            return self.node(Value::Null, self.pos);
        }
        self.flow_node(depth + 1)
    }

    fn flow_seq(&mut self, depth: usize) -> Result<Value, Error> {
        let open = self.pos;
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_flow_space()?;
            match self.ch() {
                Some(']') => {
                    self.pos += 1;
                    return Ok(Value::Seq(items));
                }
                None => return Err(self.error_at(open, "the [ list isn't closed with ]")),
                _ => {}
            }
            let start = self.pos;
            let item = self.flow_node(depth + 1)?;
            let item = if self.flow_colon()? {
                // (`[a: 1]` is a list holding a mapping of one pair)
                let value = self.flow_value(depth)?;
                self.node(Value::Map(vec![(item, value)]), start)?
            } else {
                item
            };
            items.push(item);
            self.skip_flow_space()?;
            match self.ch() {
                Some(',') => self.pos += 1,
                Some(']') => {}
                None => return Err(self.error_at(open, "the [ list isn't closed with ]")),
                Some(_) => return Err(self.error("a list's items are separated by commas")),
            }
        }
    }

    fn flow_map(&mut self, depth: usize) -> Result<Value, Error> {
        let open = self.pos;
        self.pos += 1;
        let mut pairs = Vec::new();
        loop {
            self.skip_flow_space()?;
            match self.ch() {
                Some('}') => {
                    self.pos += 1;
                    return Ok(Value::Map(pairs));
                }
                None => return Err(self.error_at(open, "the { mapping isn't closed with }")),
                Some('?') if blank(self.at(self.pos + 1)) => self.pos += 1,
                _ => {}
            }
            let key = self.flow_node(depth + 1)?;
            let value = if self.flow_colon()? { self.flow_value(depth)? } else { self.node(Value::Null, self.pos)? };
            pairs.push((key, value));
            self.skip_flow_space()?;
            match self.ch() {
                Some(',') => self.pos += 1,
                Some('}') => {}
                None => return Err(self.error_at(open, "the { mapping isn't closed with }")),
                Some(_) => return Err(self.error("a mapping's entries are separated by commas")),
            }
        }
    }
}

/// Adds a plain scalar's next line to its text: after a space, or after a line break for each empty line between.
fn fold(text: &mut String, empties: usize, more: &str) {
    if empties == 0 {
        text.push(' ');
    } else {
        text.extend(std::iter::repeat_n('\n', empties));
    }
    text.push_str(more);
}

#[cfg(test)]
mod tests {
    use crate::{Options, Value, load, load_all, load_with};

    fn text(doc: &crate::Yaml) -> &str {
        doc.as_str().unwrap_or_else(|| panic!("not text: {doc:?}"))
    }

    #[test]
    fn block_mappings_and_lists() {
        let doc = load("a: 1\nb:\n  c: two\n  d:\n    - x\n    - y: 3\n      z: 4\n    -\n      - nested\ne:\n- at the key's indent\n- too\nf: last\n").unwrap();
        assert_eq!(doc["a"].as_i64(), Some(1));
        assert_eq!(text(&doc["b"]["c"]), "two");
        assert_eq!(text(&doc["b"]["d"][0]), "x");
        assert_eq!(doc["b"]["d"][1]["z"].as_i64(), Some(4));
        assert_eq!(text(&doc["b"]["d"][2][0]), "nested");
        assert_eq!(doc["e"].as_seq().map(<[_]>::len), Some(2));
        assert_eq!(text(&doc["f"]), "last");
        assert!(load("a:\nb: 2\n").unwrap()["a"].is_null());
        assert_eq!(load("- a\n- - b\n  - c\n").unwrap()[1][1].as_str(), Some("c"));
    }

    #[test]
    fn flow_collections() {
        let doc = load("a: [1, 'two', \"three\", [4], {five: 5}]\nb: {x: 1, y: [a, b], 'q': , z}\nc: [k: v]\nd: [\n  multi,\n  line # comment\n]\ne: {\"json\":1}\n").unwrap();
        assert_eq!(doc["a"][4]["five"].as_i64(), Some(5));
        assert_eq!(text(&doc["a"][2]), "three");
        assert_eq!(text(&doc["b"]["y"][1]), "b");
        assert!(doc["b"]["q"].is_null());
        assert!(doc["b"].get("z").is_some_and(crate::Yaml::is_null));
        assert_eq!(text(&doc["c"][0]["k"]), "v");
        assert_eq!(text(&doc["d"][1]), "line");
        assert_eq!(doc["e"]["json"].as_i64(), Some(1));
        assert_eq!(load("[]").unwrap().as_seq().map(<[_]>::len), Some(0));
    }

    #[test]
    fn plain_and_quoted_scalars_fold_their_lines() {
        let doc = load("a: one\n  two\n\n  three\nb: 'it''s\n  here'\nc: \"tab\\there \\u00e9 \\\n   joined\"\nd: http://x.y/z#frag\ne: a #comment\nf: '#not a comment'\ng: -1\nh: -x\n").unwrap();
        assert_eq!(text(&doc["a"]), "one two\nthree");
        assert_eq!(text(&doc["b"]), "it's here");
        assert_eq!(text(&doc["c"]), "tab\there é joined");
        assert_eq!(text(&doc["d"]), "http://x.y/z#frag");
        assert_eq!(text(&doc["e"]), "a");
        assert_eq!(text(&doc["f"]), "#not a comment");
        assert_eq!(doc["g"].as_i64(), Some(-1));
        assert_eq!(text(&doc["h"]), "-x");
    }

    #[test]
    fn literal_and_folded_block_scalars() {
        let doc = load("a: |\n  line one\n    indented\n\n  last\nb: >\n  folded\n  together\n\n  new paragraph\n    kept\n  end\nc: |-\n  stripped\n\nd: |+\n  kept\n\ne: |2\n    two extra\nf: >-\n\n  leading empty\ng: |\nh: done\n").unwrap();
        assert_eq!(text(&doc["a"]), "line one\n  indented\n\nlast\n");
        assert_eq!(text(&doc["b"]), "folded together\nnew paragraph\n  kept\nend\n");
        assert_eq!(text(&doc["c"]), "stripped");
        assert_eq!(text(&doc["d"]), "kept\n\n");
        assert_eq!(text(&doc["e"]), "  two extra\n");
        assert_eq!(text(&doc["f"]), "\nleading empty");
        assert_eq!(text(&doc["g"]), "");
        assert_eq!(text(&doc["h"]), "done");
    }

    #[test]
    fn anchors_aliases_and_tags() {
        let doc = load("base: &b {x: 1}\ncopy: *b\nlist: &l\n  - 1\nagain: *l\nn: !!str 42\nf: !!float 3\nk: &k plain\nk2: *k\n").unwrap();
        assert_eq!(doc["copy"]["x"].as_i64(), Some(1));
        assert_eq!(doc["again"][0].as_i64(), Some(1));
        assert_eq!(text(&doc["n"]), "42");
        assert_eq!(doc["f"].value, Value::Float(3.0));
        assert_eq!(text(&doc["k2"]), "plain");
        assert_eq!(doc["copy"].line, 2, "an alias is where it's used");
        assert!(load("a: *nope").unwrap_err().message.contains("no anchor"));
    }

    #[test]
    fn aliases_that_copy_more_than_allowed_are_refused() {
        let bomb = "a: &a [x, x, x, x, x, x, x, x, x, x]\nb: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a, *a]\nc: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b, *b]\nd: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c, *c]\ne: [*d, *d, *d, *d, *d, *d, *d, *d, *d, *d]\n";
        let err = load_with(bomb, Options { most_nodes: 50_000, most_depth: 200 }).unwrap_err();
        assert!(err.message.contains("aliases"), "{err}");
        assert!(load_with(bomb, Options { most_nodes: 200_000, most_depth: 200 }).is_ok());
    }

    /// A long text or list copied many times is few values, but its bytes are counted; anchors around it copy it too.
    #[test]
    fn aliases_and_anchors_that_copy_too_many_bytes_are_refused() {
        let long = format!("a: &a {}\nb:\n{}", "x".repeat(1_000_000), "  - *a\n".repeat(5_000));
        assert!(load(&long).unwrap_err().message.contains("copy more than"));
        let around: String = (0..190).map(|n| format!("&a{n} [")).collect();
        let list = format!("{around}{}{}", "x, ".repeat(200_000), "]".repeat(190));
        assert!(load(&list).unwrap_err().message.contains("copy more than"));
        let few = format!("a: &a {}\nb: [*a, *a]\n", "x".repeat(1_000_000));
        assert!(load(&few).is_ok());
    }

    /// An alias counts as deep as what it names is, however few values that makes.
    #[test]
    fn aliases_nested_too_deep_are_refused() {
        let lines = |n: usize| (1..=n).fold(String::from("a0: &a0 x\n"), |text, n| text + &format!("a{n}: &a{n} {}*a{}{}\n", "[".repeat(50), n - 1, "]".repeat(50)));
        assert!(load(&lines(3)).is_ok());
        assert!(load(&lines(5)).unwrap_err().message.contains("nested deeper"));
    }

    #[test]
    fn collections_nested_too_deep_are_refused() {
        let deep = "- ".repeat(300) + "x";
        assert!(load(&deep).unwrap_err().message.contains("deeper"));
        let flow = "[".repeat(300) + &"]".repeat(300);
        assert!(load(&flow).unwrap_err().message.contains("deeper"));
        assert!(load_with(&"- ".repeat(20), Options { most_nodes: 1000, most_depth: 30 }).is_ok());
    }

    #[test]
    fn documents_directives_and_comments() {
        let docs = load_all("%YAML 1.2\n---\n# a comment\na: 1 # trailing\n---\n- b\n...\n--- plain\n").unwrap();
        assert_eq!(docs.len(), 3);
        assert_eq!(docs[0]["a"].as_i64(), Some(1));
        assert_eq!(text(&docs[1][0]), "b");
        assert_eq!(text(&docs[2]), "plain");
        assert_eq!(load("\u{FEFF}a: 1\r\nb: 2\r\n").unwrap()["b"].as_i64(), Some(2));
    }

    #[test]
    fn errors_name_their_line() {
        let err = load("a: 1\nb: 'open\n").unwrap_err();
        assert_eq!(err.line, 2, "{err}");
        let err = load("a: 1\n  b: 2\n").unwrap_err();
        assert_eq!(err.line, 2, "{err}");
        let err = load("a:\n\t- tab\n").unwrap_err();
        assert!(err.message.contains("tab"), "{err}");
        let err = load("a: {b: 1\n").unwrap_err();
        assert_eq!((err.line, err.column), (1, 4), "{err}");
        assert!(load("a: \"\\q\"").unwrap_err().message.contains("escape"));
    }
}
