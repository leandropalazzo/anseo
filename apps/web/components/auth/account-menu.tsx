/** Signed-in actions, shown in the navigation in hosted mode only. */
export function AccountMenu() {
  const action =
    "cursor-pointer border-0 bg-transparent p-0 text-left text-[length:var(--font-size-sm)] text-[color:var(--text-muted)] hover:text-[color:var(--text)]";
  return (
    <div data-testid="account-menu" className="flex flex-col gap-[6px] px-[8px] py-[8px]">
      {/* A full navigation, so the server reads the organizations afresh. */}
      <a href="/select-organization" className={action}>
        Switch organization
      </a>
      <form action="/logout" method="post">
        <button type="submit" className={action} data-testid="sign-out">
          Sign out
        </button>
      </form>
    </div>
  );
}
