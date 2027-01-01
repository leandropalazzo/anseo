import type { NextConfig } from "next";

import { bodyLimit, isWorkosMode } from "./lib/auth/body-limit";

const nextConfig: NextConfig = {
  experimental: {
    // The proxy makes Next.js buffer request bodies and cut off, without an
    // error, whatever exceeds this (default 10 MB). Read at server start.
    proxyClientMaxBodySize: bodyLimit(isWorkosMode(process.env.ANSEO_WEB_AUTH_MODE)),
  },
  logging: {
    incomingRequests: {
      // `next dev` prints each request with its query string. On these two
      // paths that is the WorkOS `code` and `state` and the invitation token,
      // so they are left out of the request log. A production server prints no
      // request log; its reverse proxy must drop the query string as well.
      ignore: [/^\/(?:callback|invite)(?:[/?#]|$)/],
    },
  },
};

export default nextConfig;
