from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define

T = TypeVar("T", bound="AnalyticsAxis")


@_attrs_define
class AnalyticsAxis:
    """
    Attributes:
        field (str):
        label (str):
        type_ (str):
    """

    field: str
    label: str
    type_: str

    def to_dict(self) -> dict[str, Any]:
        field = self.field

        label = self.label

        type_ = self.type_

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "field": field,
                "label": label,
                "type": type_,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        field = d.pop("field")

        label = d.pop("label")

        type_ = d.pop("type")

        analytics_axis = cls(
            field=field,
            label=label,
            type_=type_,
        )

        return analytics_axis
