from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define

if TYPE_CHECKING:
    from ..models.analytics_series_points_item import AnalyticsSeriesPointsItem


T = TypeVar("T", bound="AnalyticsSeries")


@_attrs_define
class AnalyticsSeries:
    """
    Attributes:
        id (str):
        label (str):
        points (list[AnalyticsSeriesPointsItem]):
    """

    id: str
    label: str
    points: list[AnalyticsSeriesPointsItem]

    def to_dict(self) -> dict[str, Any]:
        id = self.id

        label = self.label

        points = []
        for points_item_data in self.points:
            points_item = points_item_data.to_dict()
            points.append(points_item)

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "id": id,
                "label": label,
                "points": points,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_series_points_item import AnalyticsSeriesPointsItem

        d = dict(src_dict)
        id = d.pop("id")

        label = d.pop("label")

        points = []
        _points = d.pop("points")
        for points_item_data in _points:
            points_item = AnalyticsSeriesPointsItem.from_dict(points_item_data)

            points.append(points_item)

        analytics_series = cls(
            id=id,
            label=label,
            points=points,
        )

        return analytics_series
