from enum import Enum


class WidgetSpecChartType(str, Enum):
    AREA = "area"
    BAR = "bar"
    KPI = "kpi"
    LINE = "line"
    LIST = "list"
    SCATTER = "scatter"
    TABLE = "table"

    def __str__(self) -> str:
        return str(self.value)
