import type { NextConfig } from "next";

import { bodyLimit, isWorkosMode } from "./lib/auth/body-limit";

const nextConfig: NextConfig = {
  experimental: {
    // The proxy makes Next.js buffer request bodies and cut off, without an
    // error, whatever exceeds this (default 10 MB). Read at server start.
    proxyClientMaxBodySize: bodyLimit(isWorkosMode(process.env.ANSEO_WEB_AUTH_MODE)),
  },
};

export default nextConfig;
