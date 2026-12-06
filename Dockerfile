# Lets Glama and other registries start the MCP server and read its tools.
# It is only the thin stdio wrapper: tool calls need the yap-fc tray app on the same machine.
FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl unzip \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL "https://github.com/Aayush-683/yap-fc/releases/latest/download/yap-fc.mcpb" -o /tmp/yap-fc.mcpb \
    && unzip -q /tmp/yap-fc.mcpb -d /opt/yap-fc \
    && chmod +x /opt/yap-fc/server/yap-fc-mcp-linux \
    && rm /tmp/yap-fc.mcpb
ENTRYPOINT ["/opt/yap-fc/server/yap-fc-mcp-linux"]
