from enum import Enum


class DashboardTemplateListTemplatesItemWidgetsItemWidgetType(str, Enum):
    CITATION_MATRIX = "citation_matrix"
    CLAIM_GAP_LIST = "claim_gap_list"
    KPI = "kpi"
    PROVIDER_BAR = "provider_bar"
    READINESS_SCATTER = "readiness_scatter"
    TIME_SERIES = "time_series"

    def __str__(self) -> str:
        return str(self.value)
