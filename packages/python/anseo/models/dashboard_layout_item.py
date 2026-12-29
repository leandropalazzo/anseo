from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar
from uuid import UUID

from attrs import define as _attrs_define

T = TypeVar("T", bound="DashboardLayoutItem")


@_attrs_define
class DashboardLayoutItem:
    """
    Attributes:
        h (int):
        w (int): x + w must not exceed 12.
        widget_id (UUID):
        x (int):
        y (int):
    """

    h: int
    w: int
    widget_id: UUID
    x: int
    y: int

    def to_dict(self) -> dict[str, Any]:
        h = self.h

        w = self.w

        widget_id = str(self.widget_id)

        x = self.x

        y = self.y

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "h": h,
                "w": w,
                "widget_id": widget_id,
                "x": x,
                "y": y,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        h = d.pop("h")

        w = d.pop("w")

        widget_id = UUID(d.pop("widget_id"))

        x = d.pop("x")

        y = d.pop("y")

        dashboard_layout_item = cls(
            h=h,
            w=w,
            widget_id=widget_id,
            x=x,
            y=y,
        )

        return dashboard_layout_item
