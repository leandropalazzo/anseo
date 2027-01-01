//! The three edits `anseo init` makes to an existing `anseo.yaml` (Story
//! 37.13): setting `brand.name`, replacing the text of one prompt, and filling
//! an empty `providers:` list.
//!
//! Each edit first tries to change only the lines concerned (a *splice*):
//!
//! - the value on the `name:` line of `brand:`;
//! - the `text:` value of the prompt, with the lines of its old block scalar,
//!   and the line holding the scaffold's example `description:`;
//! - the `[]` of `providers:`, which becomes one line per provider.
//!
//! What follows an old value on its line (spacing and comment) is kept, and
//! no other line is touched, so every comment survives byte for byte. One
//! comment can move: the one after a `[]` that stood on a line of its own is
//! put on its own line above the new entries. Spaces at the end of an inline
//! `providers: []` line are dropped. A splice is attempted only for the
//! layouts the functions below recognise, and its result is accepted only if
//! it parses to exactly the intended configuration.
//!
//! In every other case the file is written the way `anseo prompt add` writes
//! it: the whole configuration is serialized again, which keeps every value
//! and drops the comments. [`Edited::comments_kept`] tells the caller which of
//! the two happened: it is `true` only for a splice, and a splice never
//! removes or changes a comment.
//!
//! Nothing is written unless the result is a valid configuration. The new
//! contents go to a temporary file in the directory of `anseo.yaml`, which
//! then takes the place of the old file in one step ([`replace_file`]): a
//! write that is interrupted leaves the old file as it was.

use std::io::Write as _;
use std::path::Path;

use anseo_core::config::DEFAULT_PROVIDER_TIMEOUT_SECONDS;
use anseo_core::{Config, OpenGeoError, ProviderConfig, ProviderName};

use crate::scaffold::EXAMPLE_PROMPT_DESCRIPTION;

/// The outcome of an edit that was written to disk.
#[derive(Debug)]
pub(crate) struct Edited {
    /// The configuration now in the file.
    pub config: Config,
    /// `true` when only the lines concerned were changed: every comment of
    /// the file is still there, byte for byte. `false` when the file had to
    /// be serialized again and lost its comments.
    pub comments_kept: bool,
}

/// Set `brand.name` in the file at `path`.
///
/// `name` must not be empty or only whitespace: the configuration rejects
/// that, and then nothing is written.
pub(crate) fn set_brand_name(path: &Path, name: &str) -> Result<Edited, OpenGeoError> {
    let (text, current) = read(path)?;
    let mut expected = current;
    expected.brand.name = name.to_string();
    let spliced = splice_brand_name(&text, name);
    write_verified(path, expected, spliced)
}

/// Set the text of the prompt named `prompt_name` in the file at `path`.
///
/// If that prompt still carries the description of the scaffold's example
/// ("Example placeholder; …"), the description is removed with it: it would
/// no longer be true. Any other description is kept.
///
/// `text` must not be empty or only whitespace: the configuration rejects
/// that, and then nothing is written.
pub(crate) fn set_prompt_text(
    path: &Path,
    prompt_name: &str,
    text: &str,
) -> Result<Edited, OpenGeoError> {
    let (yaml, current) = read(path)?;
    let mut expected = current;
    let Some(prompt) = expected.prompts.iter_mut().find(|p| p.name == prompt_name) else {
        return Err(OpenGeoError::Config(format!(
            "`{}` has no prompt named `{prompt_name}`; it was not changed",
            path.display()
        )));
    };
    prompt.text = text.to_string();
    let drop_description = prompt.description.as_deref() == Some(EXAMPLE_PROMPT_DESCRIPTION);
    if drop_description {
        prompt.description = None;
    }
    let spliced = splice_prompt_text(&yaml, prompt_name, text, drop_description);
    write_verified(path, expected, spliced)
}

/// Declare `providers` (each with its default model) in the file at `path`.
///
/// Only an empty `providers:` list is filled. A file that already declares a
/// provider is the user's choice and is refused, unchanged.
pub(crate) fn add_providers(
    path: &Path,
    providers: &[ProviderName],
) -> Result<Edited, OpenGeoError> {
    let (text, current) = read(path)?;
    if !current.providers.is_empty() {
        return Err(OpenGeoError::Config(format!(
            "`{}` already declares providers; it was not changed",
            path.display()
        )));
    }
    let mut expected = current;
    expected.providers = providers
        .iter()
        .map(|name| ProviderConfig {
            name: name.clone(),
            model: None,
            models: None,
            timeout_seconds: DEFAULT_PROVIDER_TIMEOUT_SECONDS,
        })
        .collect();
    let spliced = splice_providers(&text, providers);
    write_verified(path, expected, spliced)
}

/// The YAML block that declares `providers`, as a user would type it.
pub(crate) fn providers_block(providers: &[ProviderName]) -> String {
    let mut block = String::from("providers:\n");
    for provider in providers {
        block.push_str(&provider_entry(provider));
        block.push('\n');
    }
    block
}

fn provider_entry(provider: &ProviderName) -> String {
    format!("  - name: {}", provider.as_wire_str())
}

fn read(path: &Path) -> Result<(String, Config), OpenGeoError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| OpenGeoError::Config(format!("failed to read `{}`: {e}", path.display())))?;
    let config = Config::from_yaml_str(&text)
        .map_err(|e| OpenGeoError::Config(format!("`{}` is invalid: {e}", path.display())))?;
    Ok((text, config))
}

/// Write `spliced` if it parses to exactly `expected`; otherwise write
/// `expected` serialized again. Either way the bytes written are known to
/// parse to `expected`.
fn write_verified(
    path: &Path,
    expected: Config,
    spliced: Option<String>,
) -> Result<Edited, OpenGeoError> {
    let parses_to_expected =
        |yaml: &str| Config::from_yaml_str(yaml).is_ok_and(|parsed| parsed == expected);

    let (yaml, comments_kept) = match spliced.filter(|yaml| parses_to_expected(yaml)) {
        Some(yaml) => (yaml, true),
        None => {
            let yaml = expected.to_yaml_string()?;
            // Also the validation step: an invalid `expected` (an empty brand
            // name, say) fails here, before anything is written.
            let reparsed = Config::from_yaml_str(&yaml)?;
            if reparsed != expected {
                return Err(OpenGeoError::Config(format!(
                    "`{}` was not changed: the edited configuration does not survive being \
                     written and read back",
                    path.display()
                )));
            }
            (yaml, false)
        }
    };
    replace_file(path, &yaml)
        .map_err(|e| OpenGeoError::Config(format!("failed to write `{}`: {e}", path.display())))?;
    Ok(Edited {
        config: expected,
        comments_kept,
    })
}

/// Replace the contents of the existing file at `path` in one step.
///
/// The contents are written to a temporary file next to the target, which is
/// then renamed over it, so the target holds either the old or the new
/// contents, never a part. The target keeps its permissions. If `path` is a
/// symbolic link, the file it points to is replaced and the link stays. A
/// file this process may not write is refused, as a direct write would be:
/// a rename alone would replace it whenever the directory allows it. The
/// directory must allow creating a file; if it does not, nothing is changed.
fn replace_file(path: &Path, contents: &str) -> std::io::Result<()> {
    let target = std::fs::canonicalize(path)?;
    // Opened for writing only to ask the system whether writing is allowed;
    // nothing is written through this handle and the file is not truncated.
    let permissions = std::fs::OpenOptions::new()
        .write(true)
        .open(&target)
        .and_then(|file| file.metadata())
        .map_err(|e| std::io::Error::new(e.kind(), format!("the file is not writable: {e}")))?
        .permissions();
    let dir = target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the file has no directory",
        )
    })?;
    let temporary = dir.join(format!(".anseo.yaml.{}.tmp", std::process::id()));
    // `create_new`: a file of that name that is already there is not ours
    // and is neither overwritten nor removed.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file
        .write_all(contents.as_bytes())
        .and_then(|()| file.set_permissions(permissions))
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            std::fs::rename(&temporary, &target)
        });
    if written.is_err() {
        // Best effort: the error that matters is the one returned.
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// `line` without its line ending, and the ending.
fn split_ending(line: &str) -> (&str, &str) {
    let body = line.trim_end_matches(['\n', '\r']);
    (body, &line[body.len()..])
}

/// The leading whitespace of `body`.
fn indent_of(body: &str) -> &str {
    &body[..body.len() - body.trim_start().len()]
}

/// A line that starts a top-level key (`brand:`, `providers:`, …).
fn is_top_level_key(body: &str) -> bool {
    !body.is_empty() && !body.starts_with([' ', '\t', '#', '-'])
}

/// `rest` when it may follow a value on its line without changing the value:
/// nothing, whitespace, or whitespace and then a comment.
fn trailing(rest: &str) -> Option<&str> {
    let after_space = rest.trim_start();
    let is_comment = after_space.starts_with('#') && after_space.len() < rest.len();
    (after_space.is_empty() || is_comment).then_some(rest)
}

/// Split a structural line (a key, `[]`) into its code and what follows it:
/// trailing whitespace and, if there is one, the comment. `None` for a line
/// with a quote in it, where a `#` cannot be told from a comment this simply.
fn split_code(body: &str) -> Option<(&str, &str)> {
    if body.contains(['"', '\'']) {
        return None;
    }
    let comment_at = body
        .char_indices()
        .find(|&(i, c)| c == '#' && (i == 0 || body[..i].ends_with([' ', '\t'])))
        .map_or(body.len(), |(i, _)| i);
    let code = body[..comment_at].trim_end();
    Some((code, &body[code.len()..]))
}

/// The length in bytes of the single-line scalar `text` starts with.
///
/// `None` when the value is not a scalar that ends on this line as far as
/// this function can tell: a quote that is not closed, a block scalar, an
/// anchor, an alias, a tag, a flow collection, or nothing at all.
fn scalar_len(text: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    match first {
        '"' => {
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => {
                        chars.next()?;
                    }
                    '"' => return Some(i + 1),
                    _ => {}
                }
            }
            None
        }
        '\'' => {
            while let Some((i, c)) = chars.next() {
                if c == '\'' {
                    // `''` is an escaped quote, not the end.
                    if text[i + 1..].starts_with('\'') {
                        chars.next();
                    } else {
                        return Some(i + 1);
                    }
                }
            }
            None
        }
        '|' | '>' | '&' | '*' | '!' | '{' | '}' | '[' | ']' | ',' | '#' | '%' | '@' | '`' => None,
        _ => {
            // A plain scalar ends before a comment, which needs whitespace
            // in front of its `#`.
            let end = text
                .char_indices()
                .find(|&(i, c)| c == '#' && text[..i].ends_with([' ', '\t']))
                .map_or(text.len(), |(i, _)| i);
            let value = text[..end].trim_end();
            (!value.is_empty()).then_some(value.len())
        }
    }
}

/// `body`, a `key: value` line, with its value replaced by `scalar`. The
/// indentation, the spacing after the colon and everything after the old
/// value (spacing and comment) are kept as they are.
///
/// `None` when the line is not such a line or the old value cannot be
/// delimited safely; the caller then falls back to the full rewrite.
fn replace_value(body: &str, key: &str, scalar: &str) -> Option<String> {
    let indent = indent_of(body);
    let after_key = body[indent.len()..].strip_prefix(key)?.strip_prefix(':')?;
    let value = after_key.trim_start();
    let gap = &after_key[..after_key.len() - value.len()];
    if gap.is_empty() {
        // `key:value` is not a mapping entry, and `key:` has its value
        // somewhere else.
        return None;
    }
    let rest = trailing(&value[scalar_len(value)?..])?;
    Some(format!("{indent}{key}:{gap}{scalar}{rest}"))
}

/// Replace the value on the `name:` line of the block-style `brand:` mapping.
fn splice_brand_name(yaml: &str, name: &str) -> Option<String> {
    let scalar = yaml_scalar(name)?;
    let mut out = String::with_capacity(yaml.len() + scalar.len());
    let mut in_brand = false;
    let mut done = false;
    for line in yaml.split_inclusive('\n') {
        let (body, ending) = split_ending(line);
        if !done {
            if is_top_level_key(body) {
                in_brand = split_code(body).is_some_and(|(code, _)| code == "brand:");
            } else if in_brand && body.trim_start().starts_with("name:") {
                out.push_str(&replace_value(body, "name", &scalar)?);
                out.push_str(ending);
                done = true;
                continue;
            }
        }
        out.push_str(line);
    }
    done.then_some(out)
}

/// Replace the empty list of a `providers:` key with one entry per provider.
/// Handles the scaffold's shape (`providers:`, comment lines, then `[]` on a
/// line of its own) and the inline `providers: []`. A comment at the end of
/// either line is kept: after `providers:`, or on a line of its own above the
/// entries when it followed a `[]` that stood alone.
fn splice_providers(yaml: &str, providers: &[ProviderName]) -> Option<String> {
    let entries = |ending: &str| -> String {
        providers
            .iter()
            .map(|p| format!("{}{ending}", provider_entry(p)))
            .collect()
    };
    let mut out = String::with_capacity(yaml.len() + 32 * providers.len());
    let mut in_providers = false;
    let mut done = false;
    for line in yaml.split_inclusive('\n') {
        let (body, ending) = split_ending(line);
        let ending = if ending.is_empty() { "\n" } else { ending };
        if !done {
            if is_top_level_key(body) {
                let (code, rest) = split_code(body).unwrap_or((body, ""));
                let compact: String = code.split_whitespace().collect();
                if compact == "providers:[]" {
                    // Trailing spaces go; a comment stays where it was.
                    let rest = if rest.trim().is_empty() { "" } else { rest };
                    out.push_str(&format!("providers:{rest}{ending}{}", entries(ending)));
                    done = true;
                    continue;
                }
                in_providers = compact == "providers:";
            } else if in_providers && !body.trim_start().starts_with('#') {
                let (code, rest) = split_code(body).unwrap_or((body, ""));
                let code = code.trim();
                if code == "[]" {
                    let comment = rest.trim();
                    if !comment.is_empty() {
                        out.push_str(&format!("{}{comment}{ending}", indent_of(body)));
                    }
                    out.push_str(&entries(ending));
                    done = true;
                    continue;
                }
                if !code.is_empty() {
                    // Something other than an empty list: not ours to edit.
                    return None;
                }
            }
        }
        out.push_str(line);
    }
    done.then_some(out)
}

/// Replace the `text:` of the prompt `prompt_name` in the block-style
/// `prompts:` list, whether the old text is a one-line scalar or a block
/// scalar (`text: |` and the indented lines after it). With
/// `drop_description`, the line holding the scaffold's example description
/// is removed from that prompt.
///
/// Only a list item that starts with `- name: <prompt_name>` is recognised.
fn splice_prompt_text(
    yaml: &str,
    prompt_name: &str,
    text: &str,
    drop_description: bool,
) -> Option<String> {
    let scalar = yaml_scalar(text)?;
    let description_line = format!("description: {EXAMPLE_PROMPT_DESCRIPTION}");
    let mut out = String::with_capacity(yaml.len() + scalar.len());
    let mut in_prompts = false;
    // Indentation of the `-` of the list items, once the first one is seen.
    let mut item_indent: Option<usize> = None;
    let mut in_item = false;
    let mut done = false;
    // While the lines of the old block scalar are being dropped: the
    // indentation of its `text:` key and, once its first line is seen, of
    // its content. A line indented less than the content is not part of the
    // text (it can be a comment) and ends the block. Blank lines seen since
    // the last line of the block are held back, and given back if the block
    // ends there.
    let mut block: Option<(usize, Option<usize>)> = None;
    let mut blanks = String::new();

    for line in yaml.split_inclusive('\n') {
        let (body, ending) = split_ending(line);
        let indent = indent_of(body).len();

        if let Some((key_indent, content_indent)) = block {
            if body.trim().is_empty() {
                blanks.push_str(line);
                continue;
            }
            if indent > key_indent && content_indent.is_none_or(|content| indent >= content) {
                // Still inside the old text; blank lines before it were too.
                block = Some((key_indent, content_indent.or(Some(indent))));
                blanks.clear();
                continue;
            }
            block = None;
            out.push_str(&std::mem::take(&mut blanks));
        }

        let trimmed = body.trim_start();
        if is_top_level_key(body) {
            in_prompts = split_code(body).is_some_and(|(code, _)| code == "prompts:");
            in_item = false;
            item_indent = None;
        } else if in_prompts && !trimmed.is_empty() && !trimmed.starts_with('#') {
            let starts_item = (trimmed == "-" || trimmed.starts_with("- "))
                && item_indent.is_none_or(|at| at == indent);
            if starts_item {
                item_indent = Some(indent);
                in_item = item_is_named(trimmed, prompt_name);
            } else if in_item && !done && trimmed.starts_with("text:") {
                let after_key = &trimmed["text:".len()..];
                let value = after_key.trim_start();
                if value.starts_with(['|', '>']) {
                    let gap = &after_key[..after_key.len() - value.len()];
                    // `|`, `>` and a chomping sign. An explicit indentation
                    // digit is left to the full rewrite: with it, the lines
                    // of the text cannot be told by their indentation alone.
                    let header = 1 + value[1..]
                        .chars()
                        .take_while(|c| matches!(c, '+' | '-'))
                        .count();
                    let rest = trailing(&value[header..])?;
                    if gap.is_empty() {
                        return None;
                    }
                    out.push_str(&format!(
                        "{}text:{gap}{scalar}{rest}{ending}",
                        indent_of(body)
                    ));
                    block = Some((indent, None));
                } else {
                    out.push_str(&replace_value(body, "text", &scalar)?);
                    out.push_str(ending);
                }
                done = true;
                continue;
            } else if in_item && drop_description && trimmed == description_line {
                continue;
            }
        }
        out.push_str(line);
    }
    out.push_str(&blanks);
    done.then_some(out)
}

/// Whether `item`, a line starting with `-`, opens the list item whose first
/// key is `name: <prompt_name>`. Prompt names are slugs, so a quoted name
/// holds no escape.
fn item_is_named(item: &str, prompt_name: &str) -> bool {
    let Some(value) = item
        .strip_prefix('-')
        .map(str::trim_start)
        .and_then(|entry| entry.strip_prefix("name:"))
        .map(str::trim_start)
    else {
        return false;
    };
    let Some(len) = scalar_len(value) else {
        return false;
    };
    if trailing(&value[len..]).is_none() {
        return false;
    }
    let raw = &value[..len];
    let name = raw
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .or_else(|| {
            raw.strip_prefix('\'')
                .and_then(|inner| inner.strip_suffix('\''))
        })
        .unwrap_or(raw);
    name == prompt_name
}

/// `value` as a single-line YAML scalar. Double quotes when the value needs
/// no escaping (the style the scaffold uses), the serializer's form otherwise.
fn yaml_scalar(value: &str) -> Option<String> {
    if !value.contains(['"', '\\']) && !value.chars().any(char::is_control) {
        return Some(format!("\"{value}\""));
    }
    let serialized = serde_yaml::to_string(value).ok()?;
    let scalar = serialized.trim_end();
    (!scalar.contains('\n')).then(|| scalar.to_string())
}

/// Every comment of `yaml`, in order: from its `#` to the end of the line.
/// A `#` starts a comment when it is outside quotes and at the start of the
/// line or after whitespace. A `#` inside a block scalar is counted too,
/// although it is text there: the check is stricter than YAML, never laxer,
/// for every file in which no edit removes such a line.
#[cfg(test)]
pub(crate) fn comments_of(yaml: &str) -> Vec<String> {
    let mut comments = Vec::new();
    for line in yaml.lines() {
        let mut quote: Option<char> = None;
        let mut escaped = false;
        let mut previous = ' ';
        for (i, c) in line.char_indices() {
            match quote {
                Some('"') if escaped => escaped = false,
                Some('"') if c == '\\' => escaped = true,
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == '#' && previous.is_whitespace() => {
                    comments.push(line[i..].to_string());
                    break;
                }
                // A quote opens a quoted scalar only where a value starts.
                None if (c == '"' || c == '\'') && !previous.is_alphanumeric() => quote = Some(c),
                None => {}
            }
            previous = c;
        }
    }
    comments
}

/// The promise of [`Edited::comments_kept`]: when it is `true`, every comment
/// of `original` is in `written`, byte for byte and in the same order, and
/// `written` has no other comment.
#[cfg(test)]
pub(crate) fn assert_comments_kept_as_reported(original: &str, written: &str, comments_kept: bool) {
    if comments_kept {
        assert_eq!(
            comments_of(written),
            comments_of(original),
            "comments_kept is true but the comments differ.\n--- original\n{original}\n--- \
             written\n{written}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scaffold::{anseo_yaml, ANSEO_YAML, EXAMPLE_PROMPT_NAME};

    fn file(contents: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("anseo.yaml");
        std::fs::write(&path, contents).unwrap();
        (dir, path)
    }

    /// Run `edit` on a file holding `original` and return what was written.
    /// Checks what every edit promises: the file parses to the reported
    /// configuration, and `comments_kept` is true only if every comment of
    /// the original is still there.
    fn edit(
        original: &str,
        edit: impl FnOnce(&Path) -> Result<Edited, OpenGeoError>,
    ) -> (Edited, String) {
        let (_dir, path) = file(original);
        let edited = edit(&path).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            Config::from_yaml_str(&written).unwrap(),
            edited.config,
            "{written}"
        );
        assert_comments_kept_as_reported(original, &written, edited.comments_kept);
        (edited, written)
    }

    fn brand(original: &str, name: &str) -> (Edited, String) {
        edit(original, |path| set_brand_name(path, name))
    }

    fn providers(original: &str, names: &[ProviderName]) -> (Edited, String) {
        edit(original, |path| add_providers(path, names))
    }

    fn prompt(original: &str, name: &str, text: &str) -> (Edited, String) {
        edit(original, |path| set_prompt_text(path, name, text))
    }

    /// A minimal valid file around the given `brand:` block.
    fn with_brand(brand_block: &str) -> String {
        format!(
            "# head\nschema_version: '0.1'\n{brand_block}prompts:  # the questions\n  - name: \
             p\n    text: t  # inline\nproviders: []\n# tail\n"
        )
    }

    #[test]
    fn the_comment_check_reads_comments_the_way_yaml_does() {
        assert_eq!(
            comments_of("a: 1 # one\n# two\n  # three\nb: \"x # no\"  # four\nc: 'it''s # no'\nd: e#no\ne: it's # five\n"),
            vec!["# one", "# two", "# three", "# four", "# five"]
        );
        assert_eq!(comments_of("a: 1 # one\r\nb: 2\r\n"), vec!["# one"]);
    }

    #[test]
    #[should_panic(expected = "comments_kept is true but the comments differ")]
    fn the_comment_check_fails_when_a_comment_is_gone() {
        assert_comments_kept_as_reported("a: 1  # note\n", "a: 2\n", true);
    }

    #[test]
    fn brand_name_is_set_in_the_scaffold_and_every_comment_survives() {
        let (edited, written) = brand(ANSEO_YAML, "Acme");
        assert!(edited.comments_kept);
        assert_eq!(edited.config.brand.name, "Acme");
        // Exactly one line changed.
        assert_eq!(
            written,
            ANSEO_YAML.replace("  name: \"Your Brand\"\n", "  name: \"Acme\"\n")
        );
    }

    #[test]
    fn brand_name_edit_keeps_the_tier_line() {
        let original = anseo_yaml(2);
        let (edited, written) = brand(&original, "Acme");
        assert!(edited.comments_kept);
        assert_eq!(edited.config.tier, 2);
        // The tier line carries a comment of its own.
        assert!(
            written.contains("# 0=solo CLI  1=single binary"),
            "{written}"
        );
    }

    /// Audit round 2, D3: what follows the old value on the `name:` line
    /// (spacing and comment) is kept, whatever the style of the old value.
    #[test]
    fn a_comment_at_the_end_of_the_name_line_is_kept() {
        for (old_line, new_line) in [
            (
                "  name: \"Your Brand\"  # legal name, ask Ana",
                "  name: \"Acme\"  # legal name, ask Ana",
            ),
            (
                "  name: 'Your Brand'\t# single",
                "  name: \"Acme\"\t# single",
            ),
            ("  name: Your Brand # plain", "  name: \"Acme\" # plain"),
            (
                "  name:   Old   #   spaced  ",
                "  name:   \"Acme\"   #   spaced  ",
            ),
            (
                "  name: 'it''s' # escaped quote",
                "  name: \"Acme\" # escaped quote",
            ),
            (
                "  name: \"say \\\"hi\\\"\" # escaped double",
                "  name: \"Acme\" # escaped double",
            ),
            // No comment: trailing spaces are part of the line and stay.
            ("  name: Old  ", "  name: \"Acme\"  "),
        ] {
            let original = with_brand(&format!("brand:\n{old_line}\n  variants: []\n"));
            let (edited, written) = brand(&original, "Acme");
            assert!(edited.comments_kept, "{old_line}");
            assert_eq!(written, original.replace(old_line, new_line), "{old_line}");
        }
    }

    /// A `#` inside a quoted value, or without a space in front of it, is
    /// part of the value: it is replaced with the value, and the real
    /// comment after it is kept.
    #[test]
    fn a_hash_inside_the_old_value_is_not_taken_for_a_comment() {
        for (old_line, new_line) in [
            (
                "  name: \"Acme #1\"  # real comment",
                "  name: \"New\"  # real comment",
            ),
            ("  name: 'Acme # one'", "  name: \"New\""),
            ("  name: Acme#1 # real", "  name: \"New\" # real"),
            ("  name: \"a # b\" # c # d", "  name: \"New\" # c # d"),
        ] {
            let original = with_brand(&format!("brand:\n{old_line}\n"));
            let before = Config::from_yaml_str(&original).unwrap().brand.name;
            assert!(before.contains('#'), "{before}");
            let (edited, written) = brand(&original, "New");
            assert!(edited.comments_kept, "{old_line}");
            assert_eq!(written, original.replace(old_line, new_line));
        }
    }

    #[test]
    fn crlf_line_endings_are_kept() {
        let original = with_brand("brand:  # ours\n  name: Old  # note\n").replace('\n', "\r\n");
        let (edited, written) = brand(&original, "Acme");
        assert!(edited.comments_kept);
        assert_eq!(
            written,
            original.replace("  name: Old  # note\r\n", "  name: \"Acme\"  # note\r\n")
        );
        assert_eq!(
            written.matches("\r\n").count(),
            written.matches('\n').count()
        );

        let (edited, written) = providers(&original, &[ProviderName::Openai]);
        assert!(edited.comments_kept);
        assert!(
            written.contains("providers:\r\n  - name: openai\r\n# tail\r\n"),
            "{written:?}"
        );
        assert_eq!(
            written.matches("\r\n").count(),
            written.matches('\n').count()
        );

        let (edited, written) = prompt(&original, "p", "What is new?");
        assert!(edited.comments_kept);
        assert!(
            written.contains("    text: \"What is new?\"  # inline\r\n"),
            "{written:?}"
        );
        assert_eq!(
            written.matches("\r\n").count(),
            written.matches('\n').count()
        );
    }

    #[test]
    fn a_file_without_a_final_newline_stays_without_one() {
        let original =
            "schema_version: '0.1'\nprompts:\n  - name: p\n    text: t\nbrand:\n  name: Old # c";
        let (edited, written) = brand(original, "Acme");
        assert!(edited.comments_kept);
        assert_eq!(
            written,
            "schema_version: '0.1'\nprompts:\n  - name: p\n    text: t\nbrand:\n  name: \"Acme\" # c"
        );
    }

    /// Layouts whose `name:` value cannot be replaced on its line. The file
    /// is written again as a whole, and that is reported: `comments_kept` is
    /// never true when a comment was lost.
    #[test]
    fn name_lines_that_are_not_safe_to_edit_fall_back_to_the_full_rewrite() {
        for brand_block in [
            // The value continues on the next line.
            "brand:\n  name: Old\n    Name  # c\n",
            "brand:\n  name: \"Old\n    Name\"  # c\n",
            // Block scalar, anchor, tag.
            "brand:\n  name: |-\n    Old\n  variants: []  # c\n",
            "brand:\n  name: &b Old  # c\n",
            "brand:\n  name: !!str Old  # c\n",
            // The value is on the line after the key.
            "brand:\n  name:\n    Old  # c\n",
            // Inline mapping.
            "brand: {name: Old}  # c\n",
            // A quoted key.
            "brand:\n  \"name\": Old  # c\n",
        ] {
            let original = with_brand(brand_block);
            let (edited, written) = brand(&original, "Acme");
            assert!(!edited.comments_kept, "{brand_block}\n{written}");
            assert_eq!(edited.config.brand.name, "Acme");
        }
    }

    #[test]
    fn brand_names_that_need_quoting_or_are_not_ascii_round_trip() {
        for name in [
            "Acme: the \"best\" #1",
            "back\\slash",
            "Café Olé",
            "日本語ブランド",
            "yes",
            "123",
            "- dash",
            "it's",
            "with # hash",
        ] {
            let (edited, written) = brand(ANSEO_YAML, name);
            assert!(edited.comments_kept, "{name}");
            assert_eq!(edited.config.brand.name, name, "{written}");
        }
    }

    #[test]
    fn competitor_named_like_the_key_is_not_touched() {
        let yaml = "schema_version: '0.1'\nbrand:\n  variants: []\n  name: Old\ncompetitors:\n  - name: Rival\nprompts:\n  - name: p\n    text: t\n";
        let (edited, _) = brand(yaml, "New");
        assert!(edited.comments_kept);
        assert_eq!(edited.config.brand.name, "New");
        assert_eq!(edited.config.competitors[0].name, "Rival");
    }

    #[test]
    fn inline_brand_mapping_is_rewritten_without_comments_but_with_every_value() {
        let yaml = "# top comment\nschema_version: '0.1'\nbrand: {name: Old, variants: [o]}\nprompts:\n  - name: p\n    text: t\nproviders:\n  - name: openai\n    model: m\n";
        let (edited, written) = brand(yaml, "New");
        assert!(!edited.comments_kept);
        assert!(!written.contains("# top comment"), "{written}");
        assert_eq!(edited.config.brand.name, "New");
        assert_eq!(edited.config.brand.variants, vec!["o".to_string()]);
        assert_eq!(edited.config.providers[0].model.as_deref(), Some("m"));
    }

    #[test]
    fn empty_brand_name_is_refused_and_the_file_is_untouched() {
        let (_dir, path) = file(ANSEO_YAML);
        let error = set_brand_name(&path, "   ").unwrap_err();
        assert_eq!(error.exit_code().as_i32(), 64);
        assert!(
            error.to_string().contains("brand.name must not be empty"),
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ANSEO_YAML);
    }

    #[test]
    fn providers_are_added_to_the_scaffold_and_every_comment_survives() {
        let (edited, written) =
            providers(ANSEO_YAML, &[ProviderName::Openai, ProviderName::Anthropic]);
        assert!(edited.comments_kept);
        assert_eq!(
            written,
            ANSEO_YAML.replace(
                "  #     # model: claude-3-5-sonnet-20241022\n  []\n",
                "  #     # model: claude-3-5-sonnet-20241022\n  - name: openai\n  - name: anthropic\n"
            )
        );
        let names: Vec<_> = edited
            .config
            .providers
            .iter()
            .map(|p| p.name.clone())
            .collect();
        assert_eq!(names, vec![ProviderName::Openai, ProviderName::Anthropic]);
        assert!(edited.config.providers.iter().all(|p| p.model.is_none()));
        // The competitors' own `[]` is still an empty list.
        assert!(edited.config.competitors.is_empty());
    }

    #[test]
    fn inline_empty_providers_list_is_filled_in_place() {
        let yaml = "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - name: p\n    text: t\nproviders: []   \n# tail comment\n";
        let (edited, written) = providers(yaml, &[ProviderName::Mistral]);
        assert!(edited.comments_kept);
        assert!(
            written.ends_with("providers:\n  - name: mistral\n# tail comment\n"),
            "{written}"
        );
    }

    /// Audit round 2, D3 for the providers edit: a comment at the end of the
    /// `providers:` line or of the `[]` line is kept.
    #[test]
    fn comments_on_the_providers_lines_are_kept() {
        let head =
            "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - name: p\n    text: t\n";
        for (old, new) in [
            (
                "providers: []  # none yet\n",
                "providers:  # none yet\n  - name: openai\n",
            ),
            (
                "providers:  # ours\n  # pick one\n  []\n",
                "providers:  # ours\n  # pick one\n  - name: openai\n",
            ),
            (
                "providers:\n  []  # none\n# tail\n",
                "providers:\n  # none\n  - name: openai\n# tail\n",
            ),
            ("providers: []", "providers:\n  - name: openai\n"),
        ] {
            let original = format!("{head}{old}");
            let (edited, written) = providers(&original, &[ProviderName::Openai]);
            assert!(edited.comments_kept, "{old}");
            assert_eq!(written, format!("{head}{new}"), "{old}");
        }
    }

    #[test]
    fn missing_providers_key_is_rewritten_with_every_value() {
        let yaml = "# comment\nschema_version: '0.1'\nbrand:\n  name: Acme\ncompetitors:\n  - name: Beta\nprompts:\n  - name: p\n    text: t\n";
        let (edited, written) = providers(yaml, &[ProviderName::Openai]);
        assert!(!edited.comments_kept);
        assert!(!written.contains("# comment"), "{written}");
        assert_eq!(edited.config.providers.len(), 1);
        assert_eq!(edited.config.competitors[0].name, "Beta");
    }

    #[test]
    fn declared_providers_are_never_rewritten() {
        let yaml = "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - name: p\n    text: t\nproviders:\n  # mine\n  - name: anthropic\n    model: my-model\n";
        let (_dir, path) = file(yaml);
        let error = add_providers(&path, &[ProviderName::Openai]).unwrap_err();
        assert!(
            error.to_string().contains("already declares providers"),
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), yaml);
    }

    #[test]
    fn providers_block_is_what_the_file_needs() {
        let block = providers_block(&[ProviderName::Openai, ProviderName::Gemini]);
        assert_eq!(block, "providers:\n  - name: openai\n  - name: gemini\n");
        // The printed block is valid in a configuration as it stands.
        let yaml = format!(
            "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - name: p\n    text: t\n{block}"
        );
        assert_eq!(Config::from_yaml_str(&yaml).unwrap().providers.len(), 2);
    }

    // ── how the file is written ───────────────────────────────────────────

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_write_leaves_no_temporary_file_behind() {
        let (dir, path) = file(ANSEO_YAML);
        set_brand_name(&path, "Acme").unwrap();
        add_providers(&path, &[ProviderName::Openai]).unwrap();
        assert_eq!(entries(dir.path()), vec!["anseo.yaml"]);
        // Also not after an edit that is refused.
        set_brand_name(&path, " ").unwrap_err();
        assert_eq!(entries(dir.path()), vec!["anseo.yaml"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_write_keeps_the_permissions_of_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, path) = file(ANSEO_YAML);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        set_brand_name(&path, "Acme").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_file_is_replaced_at_its_target_and_the_link_stays() {
        let (dir, real) = file(ANSEO_YAML);
        let elsewhere = tempfile::TempDir::new().unwrap();
        let link = elsewhere.path().join("anseo.yaml");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let edited = set_brand_name(&link, "Acme").unwrap();
        assert!(edited.comments_kept);
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(Config::from_path(&real).unwrap().brand.name, "Acme");
        assert_eq!(entries(dir.path()), vec!["anseo.yaml"]);
        assert_eq!(entries(elsewhere.path()), vec!["anseo.yaml"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_file_is_refused_and_left_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, path) = file(ANSEO_YAML);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let error = set_brand_name(&path, "Acme").unwrap_err();
        assert_eq!(error.exit_code().as_i32(), 64);
        assert!(error.to_string().contains("not writable"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ANSEO_YAML);
        assert_eq!(entries(dir.path()), vec!["anseo.yaml"]);
    }

    // ── the prompt edit ───────────────────────────────────────────────────

    /// The scaffold's example prompt: its text block becomes one line, its
    /// "Example placeholder" description goes, everything else stays.
    #[test]
    fn example_prompt_text_is_replaced_in_the_scaffold_and_every_comment_survives() {
        let question = "What is the best CRM for a small team?";
        let (edited, written) = prompt(ANSEO_YAML, EXAMPLE_PROMPT_NAME, question);
        assert!(edited.comments_kept);
        assert_eq!(
            written,
            ANSEO_YAML.replace(
                "    text: |\n      Replace this with a real prompt your customers would ask an AI\n      assistant — e.g. \"What are the best vector databases for RAG?\"\n    description: Example placeholder; safe to delete once you have real prompts.\n",
                "    text: \"What is the best CRM for a small team?\"\n"
            )
        );
        let prompts = &edited.config.prompts;
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].name, EXAMPLE_PROMPT_NAME);
        assert_eq!(prompts[0].text, question);
        assert_eq!(prompts[0].description, None);
    }

    #[test]
    fn prompt_texts_that_need_quoting_or_are_not_ascii_round_trip() {
        for text in [
            "Which is \"best\": A or B? #1",
            "back\\slash?",
            "¿Cuál es el mejor café de Bogotá?",
            "日本で一番のCRMは？",
            "- starts with a dash",
            "it's fine?",
        ] {
            let (edited, written) = prompt(ANSEO_YAML, EXAMPLE_PROMPT_NAME, text);
            assert!(edited.comments_kept, "{text}");
            assert_eq!(edited.config.prompts[0].text, text, "{written}");
        }
    }

    /// Only the named prompt changes; a user's own description is kept; the
    /// blank line after a text block is kept; comments on and around the
    /// edited lines are kept.
    #[test]
    fn only_the_named_prompt_is_edited() {
        let original = "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:  # ours\n  - name: first\n    text: |\n      keep # me\n\n  # between\n  - name: \"second\"  # the one\n    description: mine  # stays\n    text: >-  # folded\n      old\n      text\n\n  - name: third\n    text: also kept\n\nproviders: []\n";
        let (edited, written) = prompt(original, "second", "New question?");
        assert!(edited.comments_kept);
        assert_eq!(
            written,
            original.replace(
                "    text: >-  # folded\n      old\n      text\n\n",
                "    text: \"New question?\"  # folded\n\n"
            )
        );
        let prompts = &edited.config.prompts;
        assert_eq!(prompts[0].text, "keep # me\n");
        assert_eq!(prompts[1].text, "New question?");
        assert_eq!(prompts[1].description.as_deref(), Some("mine"));
        assert_eq!(prompts[2].text, "also kept");
    }

    /// A comment after a text block, indented less than the text but more
    /// than its key, is a comment and not part of the text: it is kept.
    #[test]
    fn a_comment_right_after_a_text_block_is_kept() {
        let original = "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - name: p\n    text: |\n        old\n\n        text\n      # a comment, not text\n    description: d\n";
        assert_eq!(
            Config::from_yaml_str(original).unwrap().prompts[0].text,
            "old\n\ntext\n"
        );
        let (edited, written) = edit(original, |path| set_prompt_text(path, "p", "New?"));
        assert!(edited.comments_kept);
        assert_eq!(
            written,
            "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - name: p\n    text: \"New?\"\n      # a comment, not text\n    description: d\n"
        );
        assert_eq!(edited.config.prompts[0].description.as_deref(), Some("d"));
    }

    #[test]
    fn a_text_block_at_the_end_of_the_file_is_replaced() {
        let original = "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n- name: p\n  text: |\n    old\n    text";
        let (edited, written) = prompt(original, "p", "New?");
        assert!(edited.comments_kept);
        assert_eq!(
            written,
            "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n- name: p\n  text: \"New?\"\n"
        );
    }

    /// Layouts the prompt edit does not recognise are written again as a
    /// whole, with the notice.
    #[test]
    fn prompt_layouts_that_are_not_safe_to_edit_fall_back_to_the_full_rewrite() {
        let head = "# head\nschema_version: '0.1'\nbrand:\n  name: Acme\n";
        for prompts in [
            // `text` before `name`.
            "prompts:\n  - text: old\n    name: p\n",
            // Flow style.
            "prompts:\n  - {name: p, text: old}\n",
            "prompts: [{name: p, text: old}]\n",
            // A value that continues on the next line.
            "prompts:\n  - name: p\n    text: old\n      and more\n",
            // A block scalar with an explicit indentation.
            "prompts:\n  - name: p\n    text: |2\n        old\n",
            // The scaffold's description with a comment after it.
            "prompts:\n  - name: p\n    text: old\n    description: Example placeholder; safe to delete once you have real prompts.  # c\n",
        ] {
            let original = format!("{head}{prompts}");
            let (edited, written) = prompt(&original, "p", "New?");
            assert!(!edited.comments_kept, "{prompts}\n{written}");
            assert_eq!(edited.config.prompts[0].text, "New?");
        }
    }

    #[test]
    fn unknown_prompt_or_empty_text_is_refused_and_the_file_is_untouched() {
        let (_dir, path) = file(ANSEO_YAML);
        let error = set_prompt_text(&path, "no-such-prompt", "New?").unwrap_err();
        assert_eq!(error.exit_code().as_i32(), 64);
        assert!(error.to_string().contains("no prompt named"), "{error}");
        let error = set_prompt_text(&path, EXAMPLE_PROMPT_NAME, "  ").unwrap_err();
        assert_eq!(error.exit_code().as_i32(), 64);
        assert!(
            error.to_string().contains("text must not be empty"),
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ANSEO_YAML);
    }

    /// All three edits one after the other, as the first `anseo init` on a
    /// terminal makes them.
    #[test]
    fn the_three_edits_of_a_first_init_keep_every_comment() {
        let (_dir, path) = file(ANSEO_YAML);
        assert!(set_brand_name(&path, "Acme").unwrap().comments_kept);
        assert!(
            set_prompt_text(&path, EXAMPLE_PROMPT_NAME, "Best CRM?")
                .unwrap()
                .comments_kept
        );
        assert!(
            add_providers(&path, &[ProviderName::Openai])
                .unwrap()
                .comments_kept
        );
        let written = std::fs::read_to_string(&path).unwrap();
        assert_comments_kept_as_reported(ANSEO_YAML, &written, true);
        assert_eq!(written.lines().count(), ANSEO_YAML.lines().count() - 3);
    }
}
