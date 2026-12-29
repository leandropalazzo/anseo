from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.dashboard_template_list_templates_item_widgets_item_widget_type import (
    DashboardTemplateListTemplatesItemWidgetsItemWidgetType,
)

if TYPE_CHECKING:
    from ..models.dashboard_template_list_templates_item_widgets_item_params import (
        DashboardTemplateListTemplatesItemWidgetsItemParams,
    )


T = TypeVar("T", bound="DashboardTemplateListTemplatesItemWidgetsItem")


@_attrs_define
class DashboardTemplateListTemplatesItemWidgetsItem:
    """
    Attributes:
        h (int):
        params (DashboardTemplateListTemplatesItemWidgetsItemParams):
        recipe_id (str):
        recipe_version (int):
        title (str):
        w (int): x + w must not exceed 12.
        widget_type (DashboardTemplateListTemplatesItemWidgetsItemWidgetType):
        x (int):
        y (int):
    """

    h: int
    params: DashboardTemplateListTemplatesItemWidgetsItemParams
    recipe_id: str
    recipe_version: int
    title: str
    w: int
    widget_type: DashboardTemplateListTemplatesItemWidgetsItemWidgetType
    x: int
    y: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        h = self.h

        params = self.params.to_dict()

        recipe_id = self.recipe_id

        recipe_version = self.recipe_version

        title = self.title

        w = self.w

        widget_type = self.widget_type.value

        x = self.x

        y = self.y

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "h": h,
                "params": params,
                "recipe_id": recipe_id,
                "recipe_version": recipe_version,
                "title": title,
                "w": w,
                "widget_type": widget_type,
                "x": x,
                "y": y,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_template_list_templates_item_widgets_item_params import (
            DashboardTemplateListTemplatesItemWidgetsItemParams,
        )

        d = dict(src_dict)
        h = d.pop("h")

        params = DashboardTemplateListTemplatesItemWidgetsItemParams.from_dict(
            d.pop("params")
        )

        recipe_id = d.pop("recipe_id")

        recipe_version = d.pop("recipe_version")

        title = d.pop("title")

        w = d.pop("w")

        widget_type = DashboardTemplateListTemplatesItemWidgetsItemWidgetType(
            d.pop("widget_type")
        )

        x = d.pop("x")

        y = d.pop("y")

        dashboard_template_list_templates_item_widgets_item = cls(
            h=h,
            params=params,
            recipe_id=recipe_id,
            recipe_version=recipe_version,
            title=title,
            w=w,
            widget_type=widget_type,
            x=x,
            y=y,
        )

        dashboard_template_list_templates_item_widgets_item.additional_properties = d
        return dashboard_template_list_templates_item_widgets_item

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
