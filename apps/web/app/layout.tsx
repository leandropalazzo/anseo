import type { Metadata } from "next";
import { connection } from "next/server";
import { IBM_Plex_Mono, Instrument_Serif, Plus_Jakarta_Sans } from "next/font/google";

import { ShellGate } from "@/app/_components/shell-gate";
import { HostedProvider } from "@/components/auth/hosted-context";
import { isHostedMode } from "@/lib/auth/mode";

import "./globals.css";

// Read `anseo-theme` from localStorage; fall back to `dark` (Signal default).
// Separate try/catches so a localStorage throw (Safari Private mode, quota)
// doesn't short-circuit the dark fallback.
const THEME_INIT_SCRIPT = `(function(){var s;try{s=localStorage.getItem('anseo-theme');}catch(_){}var t=(s==='light'||s==='dark')?s:'dark';document.documentElement.setAttribute('data-theme',t);})();`;

const instrumentSerif = Instrument_Serif({
  weight: "400",
  style: ["normal", "italic"],
  variable: "--font-instrument-serif",
  subsets: ["latin"],
  display: "swap",
});

const plusJakartaSans = Plus_Jakarta_Sans({
  variable: "--font-plus-jakarta-sans",
  subsets: ["latin"],
  display: "swap",
});

const ibmPlexMono = IBM_Plex_Mono({
  weight: ["400", "500", "600"],
  variable: "--font-ibm-plex-mono",
  subsets: ["latin"],
  display: "swap",
});

export const metadata: Metadata = {
  // The dashboard is a local-first operator tool with no single canonical
  // public origin, so default to localhost for dev and allow a deployment to
  // override via env (keeps OG/Twitter image URLs absolute + correct in prod).
  metadataBase: new URL(
    process.env.NEXT_PUBLIC_DASHBOARD_URL ?? "http://localhost:3000",
  ),
  title: "Anseo — Citation Intelligence",
  description:
    "Anseo Citation Intelligence — track how AI answers cite and describe your brand.",
  // Favicon / app icons (app/icon.svg, app/icon.png, app/apple-icon.png),
  // the PWA manifest (app/manifest.ts), and social images
  // (app/opengraph-image.png, app/twitter-image.png) are auto-detected by the
  // Next.js app-router metadata file conventions.
};

export default async function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  // The mode is a deployment setting, not a build one. No session is read here,
  // so public share pages render the same for every visitor.
  await connection();
  const hosted = isHostedMode();

  return (
    <html
      lang="en"
      data-auth-mode={hosted ? "workos" : undefined}
      className={`${instrumentSerif.variable} ${plusJakartaSans.variable} ${ibmPlexMono.variable} h-full`}
      suppressHydrationWarning
    >
      <head>
        <script dangerouslySetInnerHTML={{ __html: THEME_INIT_SCRIPT }} />
      </head>
      <body className="min-h-full">
        <HostedProvider hosted={hosted}>
          <ShellGate>{children}</ShellGate>
        </HostedProvider>
      </body>
    </html>
  );
}
