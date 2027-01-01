import { rethrowRedirect } from "@/lib/auth/rethrow";
import { isHostedMode } from "@/lib/auth/mode";
import { fetchMcpTools, fetchMcpCalls, type McpToolInfo, type McpCallRow } from "@/lib/api";
import { Card } from "@/components/ui/card";
import { PageHeader } from "@/components/ui/page-header";
import { ConnectOverMcp } from "./_components/connect-over-mcp";
import { ToolBrowser } from "./_components/tool-browser";
import { ActivityLog } from "./_components/activity-log";

export default async function McpPage() {
  let tools: McpToolInfo[] = [];
  let recentCalls: McpCallRow[] = [];

  // The call log is self-host only; hosted users see the tool catalogue.
  const hosted = isHostedMode();

  try {
    const [toolsResp, callsResp] = await Promise.all([
      fetchMcpTools(),
      hosted ? Promise.resolve({ calls: [] }) : fetchMcpCalls(20),
    ]);
    tools = toolsResp.tools;
    recentCalls = callsResp.calls;
  } catch (error) {
    rethrowRedirect(error);
    // Fallback to empty — shows skeleton state
  }

  return (
    <section data-testid="mcp-page" className="flex flex-col gap-[12px]">
      <PageHeader
        title="MCP Server"
        description="Tools exposed to AI agents over the Model Context Protocol — the same surfaces as the Web UI, served by the Anseo MCP server."
      />
      <ToolBrowser
        tools={tools}
        connect={
          hosted ? (
            <Card eyebrow="setup" title="Connect over MCP">
              <p className="m-0 text-[length:var(--font-size-sm)] leading-[1.55] text-[color:var(--text-muted)]">
                Connecting an MCP client is not available in the hosted product yet.
              </p>
            </Card>
          ) : (
            <ConnectOverMcp />
          )
        }
      />
      {!hosted && <ActivityLog calls={recentCalls} />}
    </section>
  );
}
