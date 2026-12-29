from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define

T = TypeVar("T", bound="AnalyticsProvenance")


@_attrs_define
class AnalyticsProvenance:
    """
    Attributes:
        executed_at (datetime.datetime):
        row_count (int):
        sql_hashes (list[str]):
        truncated (bool):
    """

    executed_at: datetime.datetime
    row_count: int
    sql_hashes: list[str]
    truncated: bool

    def to_dict(self) -> dict[str, Any]:
        executed_at = self.executed_at.isoformat()

        row_count = self.row_count

        sql_hashes = self.sql_hashes

        truncated = self.truncated

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "executed_at": executed_at,
                "row_count": row_count,
                "sql_hashes": sql_hashes,
                "truncated": truncated,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        executed_at = datetime.datetime.fromisoformat(d.pop("executed_at"))

        row_count = d.pop("row_count")

        sql_hashes = cast(list[str], d.pop("sql_hashes"))

        truncated = d.pop("truncated")

        analytics_provenance = cls(
            executed_at=executed_at,
            row_count=row_count,
            sql_hashes=sql_hashes,
            truncated=truncated,
        )

        return analytics_provenance
