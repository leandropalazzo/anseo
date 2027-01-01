import { Card } from "@/components/ui/card";
import { CodeBlock } from "@/components/ui/code-block";

const CLAUDE_DESKTOP_CONFIG = `{
  "mcpServers": {
    "anseo": {
      "command": "anseo-mcp",
      "env": {
        "ANSEO_API_KEY": "YOUR_API_KEY_HERE",
        "ANSEO_API_URL": "http://127.0.0.1:8080"
      }
    }
  }
}`;

/** Self-host only: both steps start the local MCP server binary. */
export function ConnectOverMcp() {
  return (
    <Card eyebrow="setup" title="Connect over MCP">
      <p className="m-0 text-[length:var(--font-size-sm)] leading-[1.55] text-[color:var(--text-muted)]">
        These tools are served by the Anseo MCP server, not the web UI.
        Start the server, then register it with an MCP client such as
        Claude Desktop. Calls then appear in the activity log below.
      </p>
      <div className="mt-[12px] flex flex-col gap-[10px]">
        <div>
          <div className="mb-[6px] label-eyebrow text-[color:var(--text-faint)]">
            start the server
          </div>
          <CodeBlock lang="bash" code="anseo mcp serve" />
        </div>
        <div>
          <div className="mb-[6px] label-eyebrow text-[color:var(--text-faint)]">
            claude_desktop_config.json
          </div>
          <CodeBlock lang="json" code={CLAUDE_DESKTOP_CONFIG} />
        </div>
      </div>
    </Card>
  );
}
