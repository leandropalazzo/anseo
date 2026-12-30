// Decorative layout previews for the four starter templates, as drawn on the
// library design board: [columns of 12, height in px].

const DEFAULT_LAYOUT: ReadonlyArray<readonly [number, number]> = [
  [3, 26], [3, 26], [3, 26], [3, 26], [8, 52], [4, 52],
];

const LAYOUTS: Readonly<Record<string, ReadonlyArray<readonly [number, number]>>> = {
  executive_overview: DEFAULT_LAYOUT,
  multi_llm_sov: [[12, 40], [6, 44], [6, 44]],
  technical_readiness_apex_parity: [[4, 26], [4, 26], [4, 26], [12, 26], [6, 26], [6, 26]],
  agency_client_report: [[12, 20], [4, 30], [8, 30], [12, 36]],
};

export function TemplateThumbnail({ templateId }: { templateId: string }) {
  return (
    <div
      aria-hidden
      data-testid="template-thumbnail"
      className="grid min-h-[110px] grid-cols-12 content-start gap-[4px] rounded-[var(--radius-sm)] bg-[color:var(--bg-elev-2)] p-[10px]"
    >
      {(LAYOUTS[templateId] ?? DEFAULT_LAYOUT).map(([span, height], i) => (
        <span
          key={i}
          className="rounded-[4px] border border-[color:var(--border)] bg-[color:var(--bg-elev)]"
          style={{ gridColumn: `span ${span}`, height }}
        />
      ))}
    </div>
  );
}
