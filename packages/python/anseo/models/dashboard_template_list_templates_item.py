from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.dashboard_template_list_templates_item_widgets_item import (
        DashboardTemplateListTemplatesItemWidgetsItem,
    )


T = TypeVar("T", bound="DashboardTemplateListTemplatesItem")


@_attrs_define
class DashboardTemplateListTemplatesItem:
    """
    Attributes:
        description (str):
        name (str):
        template_id (str):
        version (int):
        widgets (list[DashboardTemplateListTemplatesItemWidgetsItem]):
    """

    description: str
    name: str
    template_id: str
    version: int
    widgets: list[DashboardTemplateListTemplatesItemWidgetsItem]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        description = self.description

        name = self.name

        template_id = self.template_id

        version = self.version

        widgets = []
        for widgets_item_data in self.widgets:
            widgets_item = widgets_item_data.to_dict()
            widgets.append(widgets_item)

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "description": description,
                "name": name,
                "template_id": template_id,
                "version": version,
                "widgets": widgets,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_template_list_templates_item_widgets_item import (
            DashboardTemplateListTemplatesItemWidgetsItem,
        )

        d = dict(src_dict)
        description = d.pop("description")

        name = d.pop("name")

        template_id = d.pop("template_id")

        version = d.pop("version")

        widgets = []
        _widgets = d.pop("widgets")
        for widgets_item_data in _widgets:
            widgets_item = DashboardTemplateListTemplatesItemWidgetsItem.from_dict(
                widgets_item_data
            )

            widgets.append(widgets_item)

        dashboard_template_list_templates_item = cls(
            description=description,
            name=name,
            template_id=template_id,
            version=version,
            widgets=widgets,
        )

        dashboard_template_list_templates_item.additional_properties = d
        return dashboard_template_list_templates_item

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
