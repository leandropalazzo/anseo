from enum import Enum


class DashboardGlobalFiltersCompare(str, Enum):
    NONE = "none"
    PREVIOUS_PERIOD = "previous_period"
    PREVIOUS_YEAR = "previous_year"

    def __str__(self) -> str:
        return str(self.value)
