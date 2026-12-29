from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.dashboard_widget_widget_type import DashboardWidgetWidgetType

if TYPE_CHECKING:
    from ..models.dashboard_widget_options import DashboardWidgetOptions
    from ..models.dashboard_widget_params import DashboardWidgetParams


T = TypeVar("T", bound="DashboardWidget")


@_attrs_define
class DashboardWidget:
    """
    Attributes:
        created_at (datetime.datetime):
        h (int):
        id (UUID):
        options (DashboardWidgetOptions):
        params (DashboardWidgetParams):
        recipe_id (str):
        recipe_version (int):
        title (None | str):
        updated_at (datetime.datetime):
        w (int): x + w must not exceed 12.
        widget_type (DashboardWidgetWidgetType):
        x (int):
        y (int):
    """

    created_at: datetime.datetime
    h: int
    id: UUID
    options: DashboardWidgetOptions
    params: DashboardWidgetParams
    recipe_id: str
    recipe_version: int
    title: None | str
    updated_at: datetime.datetime
    w: int
    widget_type: DashboardWidgetWidgetType
    x: int
    y: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        created_at = self.created_at.isoformat()

        h = self.h

        id = str(self.id)

        options = self.options.to_dict()

        params = self.params.to_dict()

        recipe_id = self.recipe_id

        recipe_version = self.recipe_version

        title: None | str
        title = self.title

        updated_at = self.updated_at.isoformat()

        w = self.w

        widget_type = self.widget_type.value

        x = self.x

        y = self.y

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "created_at": created_at,
                "h": h,
                "id": id,
                "options": options,
                "params": params,
                "recipe_id": recipe_id,
                "recipe_version": recipe_version,
                "title": title,
                "updated_at": updated_at,
                "w": w,
                "widget_type": widget_type,
                "x": x,
                "y": y,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_widget_options import DashboardWidgetOptions
        from ..models.dashboard_widget_params import DashboardWidgetParams

        d = dict(src_dict)
        created_at = datetime.datetime.fromisoformat(d.pop("created_at"))

        h = d.pop("h")

        id = UUID(d.pop("id"))

        options = DashboardWidgetOptions.from_dict(d.pop("options"))

        params = DashboardWidgetParams.from_dict(d.pop("params"))

        recipe_id = d.pop("recipe_id")

        recipe_version = d.pop("recipe_version")

        def _parse_title(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        title = _parse_title(d.pop("title"))

        updated_at = datetime.datetime.fromisoformat(d.pop("updated_at"))

        w = d.pop("w")

        widget_type = DashboardWidgetWidgetType(d.pop("widget_type"))

        x = d.pop("x")

        y = d.pop("y")

        dashboard_widget = cls(
            created_at=created_at,
            h=h,
            id=id,
            options=options,
            params=params,
            recipe_id=recipe_id,
            recipe_version=recipe_version,
            title=title,
            updated_at=updated_at,
            w=w,
            widget_type=widget_type,
            x=x,
            y=y,
        )

        dashboard_widget.additional_properties = d
        return dashboard_widget

    @property
    def additional_keys(self) -> list[str]:
        return list(self.additional_properties.keys())

    def __getitem__(self, key: str) -> Any:
        return self.additional_properties[key]

    def __setitem__(self, key: str, value: Any) -> None:
        self.additional_properties[key] = value

    def __delitem__(self, key: str) -> None:
        del self.additional_properties[key]

    def __contains__(self, key: str) -> bool:
        return key in self.additional_properties
