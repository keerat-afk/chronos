//! A single-statement, read-only temporal language. Offsets are UTF-8 bytes.
use crate::{evidence, lab, store::Store};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

#[derive(Debug, PartialEq)]
pub enum Query {
    FirstChange(String),
    BeforeCall(String),
    Before(usize),
    State(usize),
    Preceding(Option<usize>),
    Influences(usize),
    Diff(usize, usize),
    Branches,
}
#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Number(usize),
    End,
}
struct Parser {
    tokens: std::vec::IntoIter<(usize, Token)>,
}

fn lex(source: &str) -> Result<Parser> {
    ensure!(source.len() <= 1024, "CQL statement exceeds 1024 bytes");
    let mut tokens = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let offset = i;
        let token = match bytes[i] {
            b if b.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b if b.is_ascii_alphabetic() => {
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1
                }
                Token::Word(source[offset..i].to_ascii_uppercase())
            }
            b if b.is_ascii_digit() => {
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1
                }
                Token::Number(
                    source[offset..i]
                        .parse()
                        .with_context(|| format!("cursor overflows at byte {offset}"))?,
                )
            }
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                ensure!(i < bytes.len(), "unclosed quote at byte {offset}");
                i += 1;
                Token::Text(
                    serde_json::from_str(&source[offset..i])
                        .with_context(|| format!("invalid string at byte {offset}"))?,
                )
            }
            _ => bail!("unexpected character at byte {offset}"),
        };
        tokens.push((offset, token));
        ensure!(
            i == bytes.len() || bytes[i].is_ascii_whitespace(),
            "expected whitespace at byte {i}"
        );
    }
    tokens.push((i, Token::End));
    Ok(Parser {
        tokens: tokens.into_iter(),
    })
}
impl Parser {
    fn next(&mut self) -> (usize, Token) {
        self.tokens.next().expect("parser stops at end token")
    }
    fn keyword(&mut self, k: &str) -> Result<()> {
        let (i, t) = self.next();
        ensure!(t == Token::Word(k.into()), "expected {k} at byte {i}");
        Ok(())
    }
    fn name(&mut self) -> Result<String> {
        let (i, t) = self.next();
        match t {
            Token::Text(x)
                if !x.is_empty() && x.len() <= 256 && !x.chars().any(char::is_control) =>
            {
                Ok(x)
            }
            _ => bail!("expected a non-empty quoted name up to 256 bytes at byte {i}"),
        }
    }
    fn cursor(&mut self) -> Result<usize> {
        let (i, t) = self.next();
        match t {
            Token::Number(n) => Ok(n),
            _ => bail!("expected an unsigned cursor at byte {i}"),
        }
    }
    fn accepts(&mut self, k: &str) -> bool {
        if self
            .tokens
            .as_slice()
            .first()
            .is_some_and(|(_, t)| t == &Token::Word(k.into()))
        {
            self.next();
            true
        } else {
            false
        }
    }
}
pub fn parse(source: &str) -> Result<Query> {
    let mut p = lex(source)?;
    let (i, token) = p.next();
    let Token::Word(command) = token else {
        bail!("expected a command at byte {i}")
    };
    let q = match command.as_str() {
        "FIRST" => {
            p.keyword("CHANGE")?;
            let key = p.name()?;
            ensure!(
                key.split_once('/')
                    .is_some_and(|(s, k)| !s.is_empty() && !k.is_empty()),
                "expected service/key after FIRST CHANGE"
            );
            Query::FirstChange(key)
        }
        "BEFORE" if p.accepts("CALL") => Query::BeforeCall(p.name()?),
        "BEFORE" => Query::Before(p.cursor()?),
        "PRECEDING" if p.accepts("EXCEPTION") => Query::Preceding(None),
        "PRECEDING" => Query::Preceding(Some(p.cursor()?)),
        "INFLUENCES" => Query::Influences(p.cursor()?),
        "DIFF" => Query::Diff(p.cursor()?, p.cursor()?),
        "STATE" => {
            p.keyword("AT")?;
            Query::State(p.cursor()?)
        }
        "BRANCHES" => Query::Branches,
        _ => bail!(
            "unknown command at byte {i}. Try FIRST CHANGE, BEFORE, PRECEDING, INFLUENCES, DIFF, STATE AT or BRANCHES"
        ),
    };
    let (i, end) = p.next();
    ensure!(end == Token::End, "unexpected trailing input at byte {i}");
    Ok(q)
}

pub fn execute(store: &Store, id: &str, source: &str) -> Result<Value> {
    let q = parse(source)?;
    ensure!(
        store.is_sealed(id)?,
        "CQL requires a sealed history because live cursors can move"
    );
    let total = store.count(id)?;
    let state = |cursor: usize| store.state_fast(id, cursor).map(|r| r.state);
    let check = |n: usize| -> Result<usize> {
        ensure!(n >= 1 && n <= total, "event {n} outside 1..={total}");
        Ok(n)
    };
    Ok(match q {
        Query::FirstChange(key) => {
            let at = store.first_change(id, &key)?;
            let event = if let Some(n) = at {
                store.page(id, n - 1, 1)?.pop()
            } else {
                None
            };
            json!({"key":key,"cursor":at,"event":event})
        }
        Query::BeforeCall(name) => {
            let cursor = store
                .locate(id, "function_call", Some(&name))?
                .context("function call not found")?;
            json!({"cursor":cursor-1,"state":state(cursor-1)?,"call":cursor})
        }
        Query::Before(n) => {
            let cursor = check(n)? - 1;
            json!({"cursor":cursor,"state":state(cursor)?})
        }
        Query::State(n) => json!({"cursor":n,"state":state(n)?}),
        Query::Diff(a, b) => json!({"from":a,"to":b,"changes":lab::changes(&state(a)?,&state(b)?)}),
        Query::Preceding(at) => {
            let n = match at {
                Some(n) => check(n)?,
                None => store
                    .locate(id, "exception", None)?
                    .context("no recorded exception")?,
            };
            let offset = n.saturating_sub(101);
            let rows:Vec<_>=store.page(id,offset,n-1-offset)?.iter().enumerate().map(|(i,e)|json!({"cursor":offset+i+1,"service":e.service,"kind":e.kind,"id":e.id})).collect();
            json!({"before":n,"omitted":offset,"events":rows,"order":"canonical, includes concurrent events"})
        }
        Query::Influences(n) => {
            ensure!(
                n <= evidence::MAX_SLICE,
                "slice exceeds {} events",
                evidence::MAX_SLICE
            );
            evidence::explain(&store.page(id, 0, check(n)?)?, n)?
        }
        Query::Branches => {
            let all = store.branches()?;
            let root = all
                .iter()
                .find(|b| b["id"] == id)
                .and_then(|b| b["root_id"].as_str())
                .unwrap_or(id);
            json!(
                all.iter()
                    .filter(|b| b["root_id"] == root)
                    .collect::<Vec<_>>()
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    #[test]
    fn grammar() {
        assert_eq!(
            parse(" before  Call \"quote\" ").unwrap(),
            Query::BeforeCall("quote".into())
        );
        assert_eq!(parse("DIFF 4 0").unwrap(), Query::Diff(4, 0));
        assert_eq!(
            parse("PRECEDING exception").unwrap(),
            Query::Preceding(None)
        );
        for q in [
            "",
            "DIFF 5",
            "DIFF -1 5",
            "STATE AT 0;",
            "before call \"unclosed",
            "FIRST CHANGE \"key\"",
            "INFLUENCES 9 OR",
            "STATE AT 18446744073709551616",
        ] {
            assert!(parse(q).is_err(), "{q}");
        }
        assert!(
            parse("DIFF 4 x")
                .unwrap_err()
                .to_string()
                .contains("byte 7")
        );
    }
    proptest! {
        #[test]
        fn arbitrary_text_is_safe(s in ".{0,300}"){let _=parse(&s);}
    }
}
