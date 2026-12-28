from enum import Enum


class WidgetSpecStatus(str, Enum):
    EMPTY = "empty"
    OK = "ok"
    SOURCE_UNAVAILABLE = "source_unavailable"

    def __str__(self) -> str:
        return str(self.value)
