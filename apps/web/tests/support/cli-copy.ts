// What counts as telling the reader to use a command line. The product name is
// written "Anseo"; the binary is lower case.

/** The binary followed by a subcommand, a placeholder or a flag; or the local
 *  MCP server binary. Attribute-like names such as `anseo-theme` do not match. */
export const CLI_COMMAND = /\banseo\s+[a-z<-]|\banseo-mcp\b/;

/** Other commands, and words that only make sense next to a local install.
 *  `lucide-terminal` is the class of an icon. */
export const TERMINAL_HINT =
  /\bCLI\b|\b(?:curl|npx|docker|brew|cargo|psql)\s+\S|\b(?:(?<!lucide-)terminal|command line)\b|\.ya?ml\b|\bEdit YAML\b|claude_desktop_config/;
