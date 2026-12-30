import type { NextConfig } from "next";

const nextConfig: NextConfig = {
  async rewrites() {
    const apiBase = process.env.NIGHTLY_INTERNAL_API_URL || "http://127.0.0.1:3001";
    return [
      { source: "/mcp", destination: `${apiBase}/mcp` },
      { source: "/mcp/public", destination: `${apiBase}/mcp/public` },
      { source: "/.well-known/oauth-protected-resource/mcp", destination: `${apiBase}/.well-known/oauth-protected-resource/mcp` },
      { source: "/.well-known/oauth-protected-resource", destination: `${apiBase}/.well-known/oauth-protected-resource` },
      { source: "/.well-known/oauth-authorization-server", destination: `${apiBase}/.well-known/oauth-authorization-server` },
      {
        source: "/api/v1/:path*",
        destination: `${apiBase}/api/v1/:path*`,
      },
    ];
  },
};

export default nextConfig;
