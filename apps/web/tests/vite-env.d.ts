// Vite's file globbing, used by the route and page enumeration tests. Declared
// here because pnpm does not hoist `vite/client`.
interface ImportMeta {
  glob<T = unknown>(pattern: string, options?: { eager?: boolean }): Record<string, T>;
}
