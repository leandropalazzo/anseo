import { DataTable, type WidgetViewProps } from "@/components/dashboards/widgets/shared";

export function CitationMatrixWidget({ spec }: WidgetViewProps) {
  return <DataTable table={spec.table} caption={spec.title} />;
}
