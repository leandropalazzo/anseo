#!/usr/bin/env bash
# Set the GitHub repo description, homepage and topics for leandropalazzo/anseo.
#
# NOT EXECUTED. This script is staged for review only (Story 67.2). It changes
# the public repository settings, so run it only after the maintainer approves,
# and only once `npx anseo` works (the npm package and its release must be
# published first, because the description advertises the command).
#
# Requires: gh auth login, with admin rights on the repository.
set -euo pipefail

gh repo edit leandropalazzo/anseo \
  --description "Audit a site for AI readiness, llms.txt and AI-crawler meta directives with one command: npx anseo audit <url>. Open-source GEO / AI search visibility CLI + MCP server. MIT." \
  --homepage "https://anseo.ai" \
  --add-topic ai-readiness \
  --add-topic llms-txt \
  --add-topic geo \
  --add-topic generative-engine-optimization \
  --add-topic aeo \
  --add-topic answer-engine-optimization \
  --add-topic ai-search \
  --add-topic ai-visibility \
  --add-topic ai-crawlers \
  --add-topic gptbot \
  --add-topic mcp \
  --add-topic mcp-server \
  --add-topic seo \
  --add-topic cli \
  --add-topic rust \
  --add-topic llm

# Verify
gh repo view leandropalazzo/anseo --json description,homepageUrl,repositoryTopics
