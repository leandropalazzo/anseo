from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define

T = TypeVar("T", bound="AnalyticsKpi")


@_attrs_define
class AnalyticsKpi:
    """
    Attributes:
        delta (float | None):
        label (str):
        metric_id (str):
        unit (str):
        value (float | None):
    """

    delta: float | None
    label: str
    metric_id: str
    unit: str
    value: float | None

    def to_dict(self) -> dict[str, Any]:
        delta: float | None
        delta = self.delta

        label = self.label

        metric_id = self.metric_id

        unit = self.unit

        value: float | None
        value = self.value

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "delta": delta,
                "label": label,
                "metric_id": metric_id,
                "unit": unit,
                "value": value,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)

        def _parse_delta(data: object) -> float | None:
            if data is None:
                return data
            return cast(float | None, data)

        delta = _parse_delta(d.pop("delta"))

        label = d.pop("label")

        metric_id = d.pop("metric_id")

        unit = d.pop("unit")

        def _parse_value(data: object) -> float | None:
            if data is None:
                return data
            return cast(float | None, data)

        value = _parse_value(d.pop("value"))

        analytics_kpi = cls(
            delta=delta,
            label=label,
            metric_id=metric_id,
            unit=unit,
            value=value,
        )

        return analytics_kpi
