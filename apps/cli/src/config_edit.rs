//! The two edits `anseo init` makes to an existing `anseo.yaml` (Story 37.13):
//! setting `brand.name` and filling an empty `providers:` list.
//!
//! Both edits first try to change only the lines concerned, so the comments
//! and layout of the file survive. The edited text is accepted only if it
//! parses to exactly the intended configuration. Otherwise the file is
//! written the way `anseo prompt add` writes it: the whole configuration is
//! serialized again, which keeps every value and drops the comments.
//! [`Edited::comments_kept`] tells the caller which of the two happened.
//!
//! Nothing is written unless the result is a valid configuration.

use std::path::Path;

use anseo_core::config::DEFAULT_PROVIDER_TIMEOUT_SECONDS;
use anseo_core::{Config, OpenGeoError, ProviderConfig, ProviderName};

/// The outcome of an edit that was written to disk.
#[derive(Debug)]
pub(crate) struct Edited {
    /// The configuration now in the file.
    pub config: Config,
    /// `false` when the file had to be serialized again and lost its comments.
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
    std::fs::write(path, yaml)
        .map_err(|e| OpenGeoError::Config(format!("failed to write `{}`: {e}", path.display())))?;
    Ok(Edited {
        config: expected,
        comments_kept,
    })
}

/// `line` without its line ending, and the ending.
fn split_ending(line: &str) -> (&str, &str) {
    let body = line.trim_end_matches(['\n', '\r']);
    (body, &line[body.len()..])
}

/// A line that starts a top-level key (`brand:`, `providers:`, …).
fn is_top_level_key(body: &str) -> bool {
    !body.is_empty() && !body.starts_with([' ', '\t', '#', '-'])
}

/// Replace the `name:` line of the block-style `brand:` mapping.
fn splice_brand_name(yaml: &str, name: &str) -> Option<String> {
    let scalar = yaml_scalar(name)?;
    let mut out = String::with_capacity(yaml.len() + scalar.len());
    let mut in_brand = false;
    let mut done = false;
    for line in yaml.split_inclusive('\n') {
        let (body, ending) = split_ending(line);
        if !done {
            if is_top_level_key(body) {
                in_brand = body.trim_end() == "brand:";
            } else if in_brand {
                let trimmed = body.trim_start();
                if trimmed.starts_with("name:") {
                    let indent = &body[..body.len() - trimmed.len()];
                    out.push_str(&format!("{indent}name: {scalar}{ending}"));
                    done = true;
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    done.then_some(out)
}

/// Replace the empty list of a `providers:` key with one entry per provider.
/// Handles the scaffold's shape (`providers:`, comment lines, then `[]` on a
/// line of its own) and the inline `providers: []`.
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
                let compact: String = body.split_whitespace().collect();
                if compact == "providers:[]" {
                    out.push_str(&format!("providers:{ending}{}", entries(ending)));
                    done = true;
                    continue;
                }
                in_providers = compact == "providers:";
            } else if in_providers {
                let trimmed = body.trim();
                if trimmed == "[]" {
                    out.push_str(&entries(ending));
                    done = true;
                    continue;
                }
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    // Something other than an empty list: not ours to edit.
                    return None;
                }
            }
        }
        out.push_str(line);
    }
    done.then_some(out)
}

/// `name` as a single-line YAML scalar. Double quotes when the name needs no
/// escaping (the style the scaffold uses), the serializer's form otherwise.
fn yaml_scalar(name: &str) -> Option<String> {
    if !name.contains(['"', '\\']) && !name.chars().any(char::is_control) {
        return Some(format!("\"{name}\""));
    }
    let serialized = serde_yaml::to_string(name).ok()?;
    let scalar = serialized.trim_end();
    (!scalar.contains('\n')).then(|| scalar.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scaffold::{anseo_yaml, ANSEO_YAML};

    fn file(contents: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("anseo.yaml");
        std::fs::write(&path, contents).unwrap();
        (dir, path)
    }

    fn comment_lines(yaml: &str) -> Vec<&str> {
        yaml.lines()
            .filter(|l| l.trim_start().starts_with('#'))
            .collect()
    }

    #[test]
    fn brand_name_is_set_in_the_scaffold_and_every_comment_survives() {
        let (_dir, path) = file(ANSEO_YAML);
        let edited = set_brand_name(&path, "Acme").unwrap();
        assert!(edited.comments_kept);
        assert_eq!(edited.config.brand.name, "Acme");

        let written = std::fs::read_to_string(&path).unwrap();
        // Exactly one line changed.
        assert_eq!(
            written,
            ANSEO_YAML.replace("  name: \"Your Brand\"\n", "  name: \"Acme\"\n")
        );
        assert_eq!(comment_lines(&written), comment_lines(ANSEO_YAML));
        assert_eq!(Config::from_path(&path).unwrap(), edited.config);
    }

    #[test]
    fn brand_name_edit_keeps_the_tier_line() {
        let (_dir, path) = file(&anseo_yaml(2));
        let edited = set_brand_name(&path, "Acme").unwrap();
        assert!(edited.comments_kept);
        assert_eq!(edited.config.tier, 2);
        assert_eq!(Config::from_path(&path).unwrap().tier, 2);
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
        ] {
            let (_dir, path) = file(ANSEO_YAML);
            let edited = set_brand_name(&path, name).unwrap();
            assert!(edited.comments_kept, "{name}");
            assert_eq!(Config::from_path(&path).unwrap().brand.name, name, "{name}");
        }
    }

    #[test]
    fn competitor_named_like_the_key_is_not_touched() {
        let yaml = "schema_version: '0.1'\nbrand:\n  variants: []\n  name: Old\ncompetitors:\n  - name: Rival\nprompts:\n  - name: p\n    text: t\n";
        let (_dir, path) = file(yaml);
        let edited = set_brand_name(&path, "New").unwrap();
        assert!(edited.comments_kept);
        let config = Config::from_path(&path).unwrap();
        assert_eq!(config.brand.name, "New");
        assert_eq!(config.competitors[0].name, "Rival");
    }

    #[test]
    fn inline_brand_mapping_is_rewritten_without_comments_but_with_every_value() {
        let yaml = "# top comment\nschema_version: '0.1'\nbrand: {name: Old, variants: [o]}\nprompts:\n  - name: p\n    text: t\nproviders:\n  - name: openai\n    model: m\n";
        let (_dir, path) = file(yaml);
        let edited = set_brand_name(&path, "New").unwrap();
        assert!(!edited.comments_kept);
        let config = Config::from_path(&path).unwrap();
        assert_eq!(config.brand.name, "New");
        assert_eq!(config.brand.variants, vec!["o".to_string()]);
        assert_eq!(config.providers[0].model.as_deref(), Some("m"));
        assert_eq!(config, edited.config);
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
        let (_dir, path) = file(ANSEO_YAML);
        let edited =
            add_providers(&path, &[ProviderName::Openai, ProviderName::Anthropic]).unwrap();
        assert!(edited.comments_kept);

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("  #     # model: claude-3-5-sonnet-20241022\n  - name: openai\n  - name: anthropic\n\n# Optional."),
            "{written}"
        );
        assert_eq!(comment_lines(&written), comment_lines(ANSEO_YAML));
        let config = Config::from_path(&path).unwrap();
        let names: Vec<_> = config.providers.iter().map(|p| p.name.clone()).collect();
        assert_eq!(names, vec![ProviderName::Openai, ProviderName::Anthropic]);
        assert!(config.providers.iter().all(|p| p.model.is_none()));
        // The competitors' own `[]` is still an empty list.
        assert!(config.competitors.is_empty());
        assert_eq!(config, edited.config);
    }

    #[test]
    fn inline_empty_providers_list_is_filled_in_place() {
        let yaml = "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - name: p\n    text: t\nproviders: []   \n# tail comment\n";
        let (_dir, path) = file(yaml);
        let edited = add_providers(&path, &[ProviderName::Mistral]).unwrap();
        assert!(edited.comments_kept);
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.ends_with("providers:\n  - name: mistral\n# tail comment\n"),
            "{written}"
        );
    }

    #[test]
    fn missing_providers_key_is_rewritten_with_every_value() {
        let yaml = "# comment\nschema_version: '0.1'\nbrand:\n  name: Acme\ncompetitors:\n  - name: Beta\nprompts:\n  - name: p\n    text: t\n";
        let (_dir, path) = file(yaml);
        let edited = add_providers(&path, &[ProviderName::Openai]).unwrap();
        assert!(!edited.comments_kept);
        let config = Config::from_path(&path).unwrap();
        assert_eq!(config.providers.len(), 1);
        assert_eq!(config.competitors[0].name, "Beta");
        assert_eq!(config, edited.config);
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
}
