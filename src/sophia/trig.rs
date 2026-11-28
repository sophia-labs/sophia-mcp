//! A small reader for the TriG the engine's export writes (Oxigraph's
//! serializer: full IRIs in `<>`, quoted literals with escapes, `@lang`,
//! `^^<datatype>`, bare numbers and booleans, `a`, blank nodes `_:x`,
//! `;` and `,` lists, and `<graph> { ... }` blocks). It reads what the engine
//! wrote so `graph import` can hand the pieces back to the engine's own
//! tools; it is not a general Turtle parser and refuses what it does not
//! know (collections, `[ ]`, prefixes) with a plain error.

use anyhow::{bail, Result};

/// An RDF term, kept as its N-Triples text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Iri(String),
    Blank(String),
    /// lexical form (unescaped), datatype IRI, language tag
    Literal(String, Option<String>, Option<String>),
}

impl Term {
    pub fn iri(&self) -> Option<&str> {
        match self {
            Term::Iri(i) => Some(i),
            _ => None,
        }
    }
    pub fn lexical(&self) -> Option<&str> {
        match self {
            Term::Literal(l, _, _) => Some(l),
            _ => None,
        }
    }
    /// The term in N-Triples syntax.
    pub fn nt(&self) -> String {
        match self {
            Term::Iri(i) => format!("<{i}>"),
            Term::Blank(b) => format!("_:{b}"),
            Term::Literal(l, dt, lang) => {
                let mut s = String::from("\"");
                for ch in l.chars() {
                    match ch {
                        '"' => s.push_str("\\\""),
                        '\\' => s.push_str("\\\\"),
                        '\n' => s.push_str("\\n"),
                        '\r' => s.push_str("\\r"),
                        '\t' => s.push_str("\\t"),
                        c => s.push(c),
                    }
                }
                s.push('"');
                if let Some(lang) = lang {
                    s.push('@');
                    s.push_str(lang);
                } else if let Some(dt) = dt {
                    s.push_str(&format!("^^<{dt}>"));
                }
                s
            }
        }
    }
}

/// One quad; `graph` is `None` for the default graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quad {
    pub graph: Option<Term>,
    pub s: Term,
    pub p: Term,
    pub o: Term,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Term(Term),
    A,
    Open,
    Close,
    Dot,
    Semi,
    Comma,
}

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

fn lex(text: &str) -> Result<Vec<Tok>> {
    let b: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        match c {
            c if c.is_whitespace() => i += 1,
            '#' => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
            }
            '<' => {
                let start = i + 1;
                while i < b.len() && b[i] != '>' {
                    i += 1;
                }
                if i >= b.len() {
                    bail!("an IRI is not closed");
                }
                out.push(Tok::Term(Term::Iri(b[start..i].iter().collect())));
                i += 1;
            }
            '"' => {
                if b.get(i + 1) == Some(&'"') && b.get(i + 2) == Some(&'"') {
                    bail!("long (triple-quoted) literals are not read by this importer");
                }
                i += 1;
                let mut s = String::new();
                loop {
                    let Some(&ch) = b.get(i) else {
                        bail!("a literal is not closed")
                    };
                    i += 1;
                    match ch {
                        '"' => break,
                        '\\' => {
                            let Some(&e) = b.get(i) else {
                                bail!("a bad escape")
                            };
                            i += 1;
                            match e {
                                'n' => s.push('\n'),
                                't' => s.push('\t'),
                                'r' => s.push('\r'),
                                'b' => s.push('\u{8}'),
                                'f' => s.push('\u{c}'),
                                '"' => s.push('"'),
                                '\'' => s.push('\''),
                                '\\' => s.push('\\'),
                                'u' | 'U' => {
                                    let n = if e == 'u' { 4 } else { 8 };
                                    let hex: String =
                                        b.get(i..i + n).unwrap_or(&[]).iter().collect();
                                    let code =
                                        u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
                                    let Some(code) = code else {
                                        bail!("a bad \\u escape")
                                    };
                                    s.push(code);
                                    i += n;
                                }
                                other => bail!("an unknown escape \\{other}"),
                            }
                        }
                        ch => s.push(ch),
                    }
                }
                let (mut dt, mut lang) = (None, None);
                if b.get(i) == Some(&'@') {
                    let start = i + 1;
                    i += 1;
                    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '-') {
                        i += 1;
                    }
                    lang = Some(b[start..i].iter().collect());
                } else if b.get(i) == Some(&'^') && b.get(i + 1) == Some(&'^') {
                    i += 2;
                    if b.get(i) != Some(&'<') {
                        bail!("a datatype that is not a full IRI");
                    }
                    let start = i + 1;
                    while i < b.len() && b[i] != '>' {
                        i += 1;
                    }
                    dt = Some(b[start..i].iter().collect());
                    i += 1;
                }
                out.push(Tok::Term(Term::Literal(s, dt, lang)));
            }
            '_' if b.get(i + 1) == Some(&':') => {
                let start = i + 2;
                i += 2;
                while i < b.len() && (b[i].is_alphanumeric() || "-_.".contains(b[i])) {
                    i += 1;
                }
                // A trailing '.' ends the statement, not the label.
                while i > start && b[i - 1] == '.' {
                    i -= 1;
                }
                out.push(Tok::Term(Term::Blank(b[start..i].iter().collect())));
            }
            '{' => {
                out.push(Tok::Open);
                i += 1;
            }
            '}' => {
                out.push(Tok::Close);
                i += 1;
            }
            '.' if !b.get(i + 1).is_some_and(|n| n.is_ascii_digit()) => {
                out.push(Tok::Dot);
                i += 1;
            }
            ';' => {
                out.push(Tok::Semi);
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            _ => {
                let start = i;
                while i < b.len() && !b[i].is_whitespace() && !"{};,<\"".contains(b[i]) {
                    i += 1;
                }
                let mut word: String = b[start..i].iter().collect();
                // `1 .` vs `1.`: a final '.' belongs to the statement.
                if word.ends_with('.') && word.len() > 1 {
                    word.pop();
                    i -= 1;
                }
                out.push(match word.as_str() {
                    "a" => Tok::A,
                    "true" | "false" => Tok::Term(Term::Literal(word, Some(format!("{XSD}boolean")), None)),
                    w if w.parse::<i64>().is_ok() || w.starts_with('+') && w[1..].parse::<i64>().is_ok() => {
                        Tok::Term(Term::Literal(word, Some(format!("{XSD}integer")), None))
                    }
                    w if (w.contains('e') || w.contains('E')) && w.parse::<f64>().is_ok() => {
                        Tok::Term(Term::Literal(word, Some(format!("{XSD}double")), None))
                    }
                    w if w.parse::<f64>().is_ok() => {
                        Tok::Term(Term::Literal(word, Some(format!("{XSD}decimal")), None))
                    }
                    w => bail!("this importer does not read {w:?} (prefixes, collections and [ ] are not supported)"),
                });
            }
        }
    }
    Ok(out)
}

/// Read TriG (or Turtle/N-Triples/N-Quads-free Turtle) into quads.
pub fn parse(text: &str) -> Result<Vec<Quad>> {
    let toks = lex(text)?;
    let mut quads = Vec::new();
    let mut i = 0;
    let term = |t: Option<&Tok>| -> Result<Term> {
        match t {
            Some(Tok::Term(t)) => Ok(t.clone()),
            Some(Tok::A) => Ok(Term::Iri(RDF_TYPE.into())),
            other => bail!("expected a term, found {other:?}"),
        }
    };
    let mut graph: Option<Term> = None;
    while i < toks.len() {
        if toks[i] == Tok::Close {
            if graph.is_none() {
                bail!("a '}}' without a graph block");
            }
            graph = None;
            i += 1;
            continue;
        }
        let first = term(toks.get(i))?;
        i += 1;
        if toks.get(i) == Some(&Tok::Open) {
            if graph.is_some() {
                bail!("nested graph blocks");
            }
            graph = Some(first);
            i += 1;
            continue;
        }
        // subject predicateObjectList '.'
        let s = first;
        loop {
            let p = term(toks.get(i))?;
            i += 1;
            loop {
                let o = term(toks.get(i))?;
                i += 1;
                quads.push(Quad {
                    graph: graph.clone(),
                    s: s.clone(),
                    p: p.clone(),
                    o,
                });
                if toks.get(i) == Some(&Tok::Comma) {
                    i += 1;
                } else {
                    break;
                }
            }
            match toks.get(i) {
                Some(Tok::Semi) => {
                    i += 1;
                    while toks.get(i) == Some(&Tok::Semi) {
                        i += 1;
                    }
                    if matches!(toks.get(i), Some(Tok::Dot) | Some(Tok::Close)) {
                        break;
                    }
                }
                _ => break,
            }
        }
        match toks.get(i) {
            Some(Tok::Dot) => i += 1,
            Some(Tok::Close) => {}
            other => bail!("expected '.', found {other:?}"),
        }
    }
    if graph.is_some() {
        bail!("a graph block is not closed");
    }
    Ok(quads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_engines_shape() {
        let t = "<urn:g:1> {\n\t<urn:s> a <urn:C> ;\n\t\t<urn:p> \"x \\\"y\\\"\\n\" , \"z\"@en ;\n\t\t<urn:n> 13 ;\n\t\t<urn:f> \"1.5\"^^<http://www.w3.org/2001/XMLSchema#float> ;\n\t\t<urn:b> false .\n\t_:b1 <urn:p> <urn:o> .\n}\n<urn:g:2> {\n\t<urn:a> <urn:k> <urn:b> .\n}\n";
        let q = parse(t).unwrap();
        assert_eq!(q.len(), 8);
        assert_eq!(q[0].p.iri(), Some(RDF_TYPE));
        assert_eq!(q[1].o.lexical(), Some("x \"y\"\n"));
        assert_eq!(q[1].o.nt(), "\"x \\\"y\\\"\\n\"");
        assert_eq!(q[2].o.nt(), "\"z\"@en");
        assert_eq!(
            q[3].o.nt(),
            "\"13\"^^<http://www.w3.org/2001/XMLSchema#integer>"
        );
        assert_eq!(
            q[5].o.nt(),
            "\"false\"^^<http://www.w3.org/2001/XMLSchema#boolean>"
        );
        assert_eq!(q[6].s, Term::Blank("b1".into()));
        assert_eq!(q[7].graph, Some(Term::Iri("urn:g:2".into())));
    }

    #[test]
    fn refuses_what_it_does_not_read() {
        assert!(parse("@prefix ex: <http://e/> .").is_err());
        assert!(parse("<urn:s> <urn:p> ( 1 2 ) .").is_err());
        assert!(parse("<urn:g> { <urn:s> <urn:p> <urn:o> .").is_err());
    }
}
