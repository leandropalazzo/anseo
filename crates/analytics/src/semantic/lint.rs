//! Template lint: every recipe SQL template must be one read-only
//! `SELECT` / `WITH … SELECT` statement using bind parameters only.
//!
//! The lint is deliberately strict (allow-list for function calls, no
//! comments, no quoted identifiers). It runs when the catalog is loaded, so a
//! template that fails it keeps the whole catalog from loading.

use std::collections::BTreeSet;

/// Words that must never appear outside a string literal.
const FORBIDDEN_WORDS: &[&str] = &[
    "insert",
    "update",
    "delete",
    "merge",
    "upsert",
    "drop",
    "alter",
    "create",
    "truncate",
    "grant",
    "revoke",
    "copy",
    "call",
    "do",
    "vacuum",
    "analyze",
    "analyse",
    "lock",
    "listen",
    "notify",
    "set",
    "reset",
    "begin",
    "commit",
    "rollback",
    "savepoint",
    "execute",
    "prepare",
    "deallocate",
    "refresh",
    "reindex",
    "cluster",
    "comment",
    "security",
    "into",
    "for",
    "returning",
];

/// Immutable or stable, side-effect free functions a template may call.
const ALLOWED_FUNCTIONS: &[&str] = &[
    "avg",
    "bool_or",
    "coalesce",
    "count",
    "greatest",
    "jsonb_array_elements",
    "jsonb_typeof",
    "lower",
    "max",
    "min",
    "regexp_replace",
    "replace",
    "row_number",
    "split_part",
    "strpos",
    "sum",
    "to_char",
    "translate",
];

/// Keywords that may be directly followed by `(`.
const PAREN_KEYWORDS: &[&str] = &[
    "all", "and", "any", "as", "by", "case", "else", "exists", "filter", "from", "in", "join",
    "not", "on", "or", "over", "select", "then", "union", "when", "where", "with",
];

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    Punct(char),
}

fn tokenize(sql: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' => {
                // String literal; '' is an escaped quote.
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err("unterminated string literal".into()),
                        Some('\'') if chars.get(i + 1) == Some(&'\'') => i += 2,
                        Some('\'') => break,
                        Some(_) => i += 1,
                    }
                }
                out.push(Token::Punct('\''));
                i += 1;
            }
            '"' => return Err("quoted identifiers are not allowed".into()),
            ';' => return Err("`;` is not allowed (single statement only)".into()),
            '-' if chars.get(i + 1) == Some(&'-') => return Err("comments are not allowed".into()),
            '/' if chars.get(i + 1) == Some(&'*') => return Err("comments are not allowed".into()),
            '{' | '}' => return Err("`{`/`}` interpolation markers are not allowed".into()),
            '$' => {
                let mut j = i + 1;
                while chars.get(j).is_some_and(char::is_ascii_digit) {
                    j += 1;
                }
                if j == i + 1 {
                    return Err("`$` must be followed by a bind number".into());
                }
                out.push(Token::Punct('$'));
                i = j;
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut j = i;
                while chars
                    .get(j)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    j += 1;
                }
                out.push(Token::Word(
                    chars[i..j].iter().collect::<String>().to_ascii_lowercase(),
                ));
                i = j;
            }
            c if c.is_whitespace() => i += 1,
            other => {
                out.push(Token::Punct(other));
                i += 1;
            }
        }
    }
    Ok(out)
}

/// Highest bind number referenced, checking that `$1..$max` are all present.
fn bind_numbers(sql: &str) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut rest = sql;
    while let Some(pos) = rest.find('$') {
        rest = &rest[pos + 1..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(n) = digits.parse::<usize>() {
            found.insert(n);
        }
    }
    found
}

/// A recipe that is not brand-scoped exposes organization-wide data that no
/// brand grant protects, so it must name the capability that does. A declared
/// capability must be one the catalog knows how to enforce.
pub fn lint_capability(brand_scoped: bool, declared: Option<&str>) -> Result<(), String> {
    match declared.map(str::trim) {
        None | Some("") if brand_scoped => Ok(()),
        None | Some("") => Err("is not brand-scoped and declares no required_capability".into()),
        Some(name) if super::catalog::capability_slug(name).is_some() => Ok(()),
        Some(name) => Err(format!("declares unknown required_capability `{name}`")),
    }
}

/// Validate one template. `bind_count` is the number of values the recipe
/// declares for it.
pub fn lint_template(sql: &str, bind_count: usize) -> Result<(), String> {
    let tokens = tokenize(sql)?;
    match tokens.first() {
        Some(Token::Word(w)) if w == "select" || w == "with" => {}
        _ => return Err("template must start with SELECT or WITH".into()),
    }
    for (i, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else { continue };
        if FORBIDDEN_WORDS.contains(&word.as_str()) {
            return Err(format!("forbidden keyword `{word}`"));
        }
        if word.starts_with("pg_") {
            return Err(format!(
                "server function or catalog `{word}` is not allowed"
            ));
        }
        if tokens.get(i + 1) == Some(&Token::Punct('('))
            && !ALLOWED_FUNCTIONS.contains(&word.as_str())
            && !PAREN_KEYWORDS.contains(&word.as_str())
        {
            return Err(format!("function `{word}` is not on the allow-list"));
        }
    }
    let binds = bind_numbers(sql);
    let expected: BTreeSet<usize> = (1..=bind_count).collect();
    if binds != expected {
        return Err(format!(
            "bind parameters {binds:?} do not match the {bind_count} declared values"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::lint_template;

    #[test]
    fn accepts_select_and_with() {
        lint_template("SELECT count(*) FROM t WHERE a = $1", 1).unwrap();
        lint_template("WITH x AS (SELECT 1) SELECT * FROM x", 0).unwrap();
        lint_template("SELECT 'drop; delete --' AS s", 0).unwrap();
    }

    /// `translate` maps listed characters one to one. It reads nothing but its
    /// arguments, so its result does not depend on the database locale.
    #[test]
    fn accepts_translate_for_locale_independent_folding() {
        lint_template("SELECT translate(t.a, 'AB', 'ab') FROM t WHERE t.b = $1", 1).unwrap();
    }

    #[test]
    fn rejects_writes_multiple_statements_and_side_effects() {
        for bad in [
            "DELETE FROM t",
            "UPDATE t SET a = 1",
            "INSERT INTO t VALUES (1)",
            "DROP TABLE t",
            "SELECT 1; SELECT 2",
            "SELECT 1; DROP TABLE t",
            "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
            "SELECT * INTO copy_t FROM t",
            "SELECT * FROM t FOR UPDATE",
            "SELECT nextval('s')",
            "SELECT pg_sleep(10)",
            "SELECT random()",
            "SELECT now()",
            "SELECT set_config('app.org', 'x', true)",
            "SELECT 1 -- hidden",
            "SELECT /* x */ 1",
            "SELECT \"a\" FROM t",
            "SELECT * FROM t WHERE a = '{input}' AND b = {x}",
        ] {
            assert!(lint_template(bad, 0).is_err(), "must reject: {bad}");
        }
    }

    #[test]
    fn rejects_bind_mismatch() {
        assert!(lint_template("SELECT $2", 1).is_err());
        assert!(lint_template("SELECT $1", 2).is_err());
    }
}
