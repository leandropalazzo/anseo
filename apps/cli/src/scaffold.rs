//! Scaffolded files emitted by `anseo init` (FR-10).
//!
//! Three files land in the target directory: `anseo.yaml`, `.gitignore`,
//! `README.md`. The exact bytes are part of the FR-10 contract — schema-v0.1
//! conformance of the scaffolded yaml is asserted by an integration test.

/// The brand name the scaffold puts in `anseo.yaml`. A benchmark of it would
/// measure nothing, so `anseo init` refuses one; it recognises the placeholder
/// by this constant.
pub const PLACEHOLDER_BRAND: &str = "Your Brand";

/// The name of the scaffold's example prompt.
pub const EXAMPLE_PROMPT_NAME: &str = "example-prompt";

/// The text of the scaffold's example prompt, as the configuration parser
/// returns it. It is an instruction to the user, not a question a customer
/// would ask, so `anseo init` never sends it to a provider.
/// `anseo init` recognises the example by this constant
/// ([`is_example_prompt_text`]); a test keeps it equal to what
/// [`anseo_yaml`] and [`ANSEO_YAML`] scaffold.
pub const EXAMPLE_PROMPT_TEXT: &str =
    "Replace this with a real prompt your customers would ask an AI\n\
     assistant — e.g. \"What are the best vector databases for RAG?\"\n";

/// The `description:` of the scaffold's example prompt.
pub const EXAMPLE_PROMPT_DESCRIPTION: &str =
    "Example placeholder; safe to delete once you have real prompts.";

/// Whether `text` is still the scaffold's example prompt. Runs of whitespace
/// are compared as one space, so an example that was only re-wrapped or
/// re-indented is still recognised. Any other change makes it the user's own
/// text.
pub fn is_example_prompt_text(text: &str) -> bool {
    text.split_whitespace()
        .eq(EXAMPLE_PROMPT_TEXT.split_whitespace())
}

/// Returns the scaffolded `anseo.yaml` content for the given deployment tier.
///
/// `tier` is the value chosen at `anseo init`:
/// - `0` = solo CLI (no long-running server)
/// - `1` = single binary (`anseo serve`)
/// - `2` = Docker Compose
///
/// The `tier:` key is omitted from the YAML when `tier == 0` (default, backward-compat).
pub fn anseo_yaml(tier: u8) -> String {
    let tier_line = match tier {
        0 => String::new(),
        t => format!(
            "tier: {t}             # 0=solo CLI  1=single binary (anseo serve)  2=Docker Compose\n"
        ),
    };
    format!(
        r#"# Anseo project — Phase 1 schema v0.1.
#
# This file is the canonical declaration of what to monitor (FR-23).
# Commit it to version control. Provider API keys live in your system
# keychain via `anseo login`, NEVER in this file.
schema_version: '0.1'
{tier_line}
brand:
  # Your brand's canonical name. Mentions of this string (and the variants
  # below) count toward your visibility score.
  name: "Your Brand"
  # Aliases, abbreviations, product names, common misspellings. Optional
  # but recommended — Mentions match these case-insensitively.
  variants: []

competitors:
  # Add one entry per competitor you want to compare against. Example:
  #   - name: Competitor A
  #     variants: [comp-a]
  []

prompts:
  # Each prompt is sent to every configured Provider on every `anseo prompt run`.
  # `name` is a slug (^[a-z][a-z0-9-]*$); `text` is the prompt body.
  - name: example-prompt
    text: |
      Replace this with a real prompt your customers would ask an AI
      assistant — e.g. "What are the best vector databases for RAG?"
    description: Example placeholder; safe to delete once you have real prompts.

providers:
  # Uncomment and authenticate via `anseo login openai|anthropic` to enable.
  #
  #   - name: openai
  #     # model: gpt-4o-2024-08-06       # optional; provider default
  #     # timeout_seconds: 60            # optional; default 60
  #
  #   - name: anthropic
  #     # model: claude-3-5-sonnet-20241022
  []

# Optional. Parallelism for `anseo prompt run`. Defaults to 4.
# concurrency: 4
"#,
        tier_line = tier_line
    )
}

/// The scaffolded `anseo.yaml` for tier 0 (backward-compat constant).
///
/// Prefer [`anseo_yaml(tier)`] in new code.
pub const ANSEO_YAML: &str = concat!(
    "# Anseo project — Phase 1 schema v0.1.\n",
    "#\n",
    "# This file is the canonical declaration of what to monitor (FR-23).\n",
    "# Commit it to version control. Provider API keys live in your system\n",
    "# keychain via `anseo login`, NEVER in this file.\n",
    "schema_version: '0.1'\n",
    "\n",
    "brand:\n",
    "  # Your brand's canonical name. Mentions of this string (and the variants\n",
    "  # below) count toward your visibility score.\n",
    "  name: \"Your Brand\"\n",
    "  # Aliases, abbreviations, product names, common misspellings. Optional\n",
    "  # but recommended — Mentions match these case-insensitively.\n",
    "  variants: []\n",
    "\n",
    "competitors:\n",
    "  # Add one entry per competitor you want to compare against. Example:\n",
    "  #   - name: Competitor A\n",
    "  #     variants: [comp-a]\n",
    "  []\n",
    "\n",
    "prompts:\n",
    "  # Each prompt is sent to every configured Provider on every `anseo prompt run`.\n",
    "  # `name` is a slug (^[a-z][a-z0-9-]*$); `text` is the prompt body.\n",
    "  - name: example-prompt\n",
    "    text: |\n",
    "      Replace this with a real prompt your customers would ask an AI\n",
    "      assistant — e.g. \"What are the best vector databases for RAG?\"\n",
    "    description: Example placeholder; safe to delete once you have real prompts.\n",
    "\n",
    "providers:\n",
    "  # Uncomment and authenticate via `anseo login openai|anthropic` to enable.\n",
    "  #\n",
    "  #   - name: openai\n",
    "  #     # model: gpt-4o-2024-08-06       # optional; provider default\n",
    "  #     # timeout_seconds: 60            # optional; default 60\n",
    "  #\n",
    "  #   - name: anthropic\n",
    "  #     # model: claude-3-5-sonnet-20241022\n",
    "  []\n",
    "\n",
    "# Optional. Parallelism for `anseo prompt run`. Defaults to 4.\n",
    "# concurrency: 4\n",
);

/// Deprecated alias for [`ANSEO_YAML`]. Use [`ANSEO_YAML`] in new code.
#[deprecated(since = "0.7.0", note = "use ANSEO_YAML instead")]
pub const OPENGEO_YAML: &str = ANSEO_YAML;

pub const GITIGNORE: &str = r#"# Anseo — entries scaffolded by `anseo init` (FR-10).
/data
.env
"#;

pub const README: &str = r#"# Anseo project

Scaffolded by `anseo init`.

## First benchmark (Tier 0, solo CLI)

On Tier 0, `anseo init` does not stop at the scaffold: it runs a first
benchmark and prints a verdict (brand visibility, win or loss against your
competitors, blind spot, top rival, and how many calls ran and failed). If
that has not happened yet (init ran with `--skip-benchmark`, or stopped
because `anseo.yaml` still held the placeholder text or no provider key was
configured), run it again in this directory:

```sh
anseo init
```

On a terminal it asks for your brand name while `anseo.yaml` still holds the
placeholder, for a first question while every prompt still holds the
example text, and for a provider and its API key if none is configured. It
writes the brand, the question and that provider to `anseo.yaml`.

Without a terminal, or with `--yes`, it asks nothing and does not edit
`anseo.yaml`. Placeholder text is never sent to a provider, so the benchmark
needs your own brand and at least one prompt of your own: until `anseo.yaml`
has both, init stops with exit code 64 and says what to change. Edit
`anseo.yaml` first, then set a key (for example `OPENAI_API_KEY`), then run
`anseo init --yes`. A prompt that still holds the example text is left out
when you have others.

A stored key belongs to the project, and the project is identified by
`brand.name`. So set `brand.name` before you run `anseo login <provider>`.
If you change `brand.name` later, store the key again with
`anseo login <provider>`. A key in an environment variable does not depend on
the brand name.

## Five-minute path by hand

1. Edit `anseo.yaml`:
   - Set `brand.name` and `brand.variants` to your brand.
   - Replace the text of `example-prompt` with a question your customers ask
     AI assistants, and add more `prompts` as you like. The example text is
     an instruction to you, not a question, and `anseo prompt run` would
     send it as it is.
   - Declare a provider under `providers:` (`openai` and/or `anthropic`).
     `anseo prompt run` runs only the providers listed there.
2. Authenticate at least one provider (after setting `brand.name`):
   ```sh
   anseo login openai
   anseo login anthropic
   ```
3. Run prompts and view results:
   ```sh
   anseo prompt run
   anseo dashboard open
   ```

The comments in `anseo.yaml` explain each section of the file.
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_core::Config;

    /// The constants `anseo init` uses to recognise an untouched scaffold are
    /// exactly what the scaffold holds, for every tier. If the YAML above or
    /// a constant changes alone, this fails.
    #[test]
    fn placeholder_constants_match_every_scaffolded_file() {
        let mut files = vec![ANSEO_YAML.to_string()];
        files.extend((0..=2).map(anseo_yaml));
        for yaml in files {
            let config = Config::from_yaml_str(&yaml).unwrap();
            assert_eq!(config.brand.name, PLACEHOLDER_BRAND);
            assert_eq!(config.prompts.len(), 1);
            let prompt = &config.prompts[0];
            assert_eq!(prompt.name, EXAMPLE_PROMPT_NAME);
            assert_eq!(prompt.text, EXAMPLE_PROMPT_TEXT);
            assert_eq!(
                prompt.description.as_deref(),
                Some(EXAMPLE_PROMPT_DESCRIPTION)
            );
            assert!(is_example_prompt_text(&prompt.text));
        }
    }

    #[test]
    fn example_prompt_is_recognised_by_its_words_only() {
        assert!(is_example_prompt_text(EXAMPLE_PROMPT_TEXT));
        // On one line, as an editor or a full rewrite of the file may leave it.
        let one_line = EXAMPLE_PROMPT_TEXT.replace('\n', " ");
        assert!(is_example_prompt_text(&one_line));
        assert!(is_example_prompt_text(&format!(
            "  {EXAMPLE_PROMPT_TEXT}\n"
        )));
        assert!(!is_example_prompt_text(
            "What are the best vector databases for RAG?"
        ));
        assert!(!is_example_prompt_text(""));
        assert!(!is_example_prompt_text(&format!(
            "{EXAMPLE_PROMPT_TEXT} And one more sentence."
        )));
    }
}
