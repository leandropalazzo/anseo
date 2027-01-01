// Sign-up entry (Story 66.2). The Turnstile widget adds its token to the form;
// `/signup/verify` checks it server-side before AuthKit sign-up starts.

import type { Metadata } from "next";
import Link from "next/link";
import { notFound } from "next/navigation";
import Script from "next/script";

import { AuthCard, PRIMARY_ACTION } from "@/components/auth/auth-card";
import { isHostedMode } from "@/lib/auth/mode";
import { SIGNUP_ACTION } from "@/lib/auth/turnstile";

export const metadata: Metadata = { title: "Sign up — Anseo Citation Intelligence" };
export const dynamic = "force-dynamic";

export default async function SignUpPage({
  searchParams,
}: {
  searchParams: Promise<{ error?: string }>;
}) {
  if (!isHostedMode()) notFound();
  const { error } = await searchParams;
  // Read by name at run time; only the site key reaches the browser.
  const siteKey = process.env["NEXT_PUBLIC_TURNSTILE_SITE_KEY"] ?? "";

  return (
    <AuthCard testId="signup-page" title="Create your account">
      <p className="m-0 text-[color:var(--text-muted)]">
        Complete the check below, then continue to set up your sign-in.
      </p>
      {error && (
        <p role="alert" data-testid="signup-error" className="m-0 text-[color:var(--danger)]">
          We could not verify that check. Please try it again.
        </p>
      )}
      <form action="/signup/verify" method="post" className="flex flex-col gap-[12px]">
        <div
          className="cf-turnstile min-h-[65px]"
          data-testid="turnstile-widget"
          data-sitekey={siteKey}
          data-action={SIGNUP_ACTION}
          data-size="flexible"
        />
        <button type="submit" className={PRIMARY_ACTION} data-testid="signup-continue">
          Continue to sign up
        </button>
      </form>
      <p className="m-0 text-[color:var(--text-muted)]">
        Already have an account?{" "}
        <Link href="/login" prefetch={false} className="text-[color:var(--text)] underline">
          Sign in
        </Link>
      </p>
      <Script src="https://challenges.cloudflare.com/turnstile/v0/api.js" strategy="afterInteractive" />
    </AuthCard>
  );
}
