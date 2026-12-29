from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.dashboard_global_filters import DashboardGlobalFilters
    from ..models.shared_dashboard_compare import SharedDashboardCompare
    from ..models.shared_dashboard_widgets_item import SharedDashboardWidgetsItem


T = TypeVar("T", bound="SharedDashboard")


@_attrs_define
class SharedDashboard:
    """
    Attributes:
        compare (SharedDashboardCompare):
        description (None | str):
        global_filters (DashboardGlobalFilters):
        name (str):
        widgets (list[SharedDashboardWidgetsItem]):
    """

    compare: SharedDashboardCompare
    description: None | str
    global_filters: DashboardGlobalFilters
    name: str
    widgets: list[SharedDashboardWidgetsItem]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        compare = self.compare.to_dict()

        description: None | str
        description = self.description

        global_filters = self.global_filters.to_dict()

        name = self.name

        widgets = []
        for widgets_item_data in self.widgets:
            widgets_item = widgets_item_data.to_dict()
            widgets.append(widgets_item)

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "compare": compare,
                "description": description,
                "global_filters": global_filters,
                "name": name,
                "widgets": widgets,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_global_filters import DashboardGlobalFilters
        from ..models.shared_dashboard_compare import SharedDashboardCompare
        from ..models.shared_dashboard_widgets_item import SharedDashboardWidgetsItem

        d = dict(src_dict)
        compare = SharedDashboardCompare.from_dict(d.pop("compare"))

        def _parse_description(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        description = _parse_description(d.pop("description"))

        global_filters = DashboardGlobalFilters.from_dict(d.pop("global_filters"))

        name = d.pop("name")

        widgets = []
        _widgets = d.pop("widgets")
        for widgets_item_data in _widgets:
            widgets_item = SharedDashboardWidgetsItem.from_dict(widgets_item_data)

            widgets.append(widgets_item)

        shared_dashboard = cls(
            compare=compare,
            description=description,
            global_filters=global_filters,
            name=name,
            widgets=widgets,
        )

        shared_dashboard.additional_properties = d
        return shared_dashboard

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
