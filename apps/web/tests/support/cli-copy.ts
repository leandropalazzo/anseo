// What counts as telling the reader to use a command line. The product name is
// written "Anseo"; the binary is lower case.

/** The binary followed by a subcommand, a placeholder or a flag; or the local
 *  MCP server binary. Attribute-like names such as `anseo-theme` do not match. */
export const CLI_COMMAND = /\banseo\s+[a-z<-]|\banseo-mcp\b/;

/** Some other commands, and words that point at a command line or a local config
 *  file. `lucide-terminal` is the class of an icon. */
export const TERMINAL_HINT =
  /\bCLI\b|\b(?:curl|npx|docker|brew|cargo|psql)\s+\S|\b(?:(?<!lucide-)terminal|command line)\b|\.ya?ml\b|\bEdit YAML\b|claude_desktop_config/;
