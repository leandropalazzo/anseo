// A run of a provider that has no key can fail with a message that ends in a CLI
// command (`unregistered_record` in crates/providers/src/orchestrator.rs). The
// scheduler stores it with the run, as `raw_response.error_message`. Hosted users
// have no CLI, so their run page shows the reason without the command.

const NO_KEY = /^(no client registered for `[^`]+`); run `[^`]+`$/;

/** `raw` with the command cut from that message; anything else is returned as it is. */
export function withoutCliAdvice(raw: unknown): unknown {
  if (typeof raw !== "object" || raw === null || !("error_message" in raw)) return raw;
  const { error_message: message } = raw;
  if (typeof message !== "string") return raw;
  return { ...raw, error_message: message.replace(NO_KEY, "$1") };
}
