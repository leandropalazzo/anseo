import { DashboardWorkspace } from "@/components/dashboards/dashboard-workspace";

export default async function DashboardPage({ params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  return <DashboardWorkspace key={id} dashboardId={id} />;
}
