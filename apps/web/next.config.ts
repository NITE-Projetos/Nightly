import type { NextConfig } from "next";

const nextConfig: NextConfig = {
  async rewrites() {
    const apiBase = process.env.NIGHTLY_INTERNAL_API_URL || "http://127.0.0.1:3001";
    return [
      { source: "/mcp", destination: `${apiBase}/mcp` },
      {
        source: "/api/v1/:path*",
        destination: `${apiBase}/api/v1/:path*`,
      },
    ];
  },
};

export default nextConfig;
