from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define

if TYPE_CHECKING:
    from ..models.analytics_axis import AnalyticsAxis


T = TypeVar("T", bound="WidgetSpecAxes")


@_attrs_define
class WidgetSpecAxes:
    """
    Attributes:
        x (AnalyticsAxis):
        y (AnalyticsAxis):
    """

    x: AnalyticsAxis
    y: AnalyticsAxis

    def to_dict(self) -> dict[str, Any]:
        x = self.x.to_dict()

        y = self.y.to_dict()

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "x": x,
                "y": y,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_axis import AnalyticsAxis

        d = dict(src_dict)
        x = AnalyticsAxis.from_dict(d.pop("x"))

        y = AnalyticsAxis.from_dict(d.pop("y"))

        widget_spec_axes = cls(
            x=x,
            y=y,
        )

        return widget_spec_axes
