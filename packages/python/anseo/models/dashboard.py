from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.dashboard_global_filters import DashboardGlobalFilters
    from ..models.dashboard_item_permissions import DashboardItemPermissions
    from ..models.dashboard_widget import DashboardWidget


T = TypeVar("T", bound="Dashboard")


@_attrs_define
class Dashboard:
    """
    Attributes:
        created_at (datetime.datetime):
        created_by (None | UUID):
        description (None | str):
        global_filters (DashboardGlobalFilters):
        id (UUID):
        is_pinned (bool):
        name (str):
        permissions (DashboardItemPermissions):
        pinned_at (datetime.datetime | None):
        template_id (None | str):
        updated_at (datetime.datetime):
        updated_by (None | UUID):
        widgets (list[DashboardWidget]):
    """

    created_at: datetime.datetime
    created_by: None | UUID
    description: None | str
    global_filters: DashboardGlobalFilters
    id: UUID
    is_pinned: bool
    name: str
    permissions: DashboardItemPermissions
    pinned_at: datetime.datetime | None
    template_id: None | str
    updated_at: datetime.datetime
    updated_by: None | UUID
    widgets: list[DashboardWidget]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        created_at = self.created_at.isoformat()

        created_by: None | str
        if isinstance(self.created_by, UUID):
            created_by = str(self.created_by)
        else:
            created_by = self.created_by

        description: None | str
        description = self.description

        global_filters = self.global_filters.to_dict()

        id = str(self.id)

        is_pinned = self.is_pinned

        name = self.name

        permissions = self.permissions.to_dict()

        pinned_at: None | str
        if isinstance(self.pinned_at, datetime.datetime):
            pinned_at = self.pinned_at.isoformat()
        else:
            pinned_at = self.pinned_at

        template_id: None | str
        template_id = self.template_id

        updated_at = self.updated_at.isoformat()

        updated_by: None | str
        if isinstance(self.updated_by, UUID):
            updated_by = str(self.updated_by)
        else:
            updated_by = self.updated_by

        widgets = []
        for widgets_item_data in self.widgets:
            widgets_item = widgets_item_data.to_dict()
            widgets.append(widgets_item)

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "created_at": created_at,
                "created_by": created_by,
                "description": description,
                "global_filters": global_filters,
                "id": id,
                "is_pinned": is_pinned,
                "name": name,
                "permissions": permissions,
                "pinned_at": pinned_at,
                "template_id": template_id,
                "updated_at": updated_at,
                "updated_by": updated_by,
                "widgets": widgets,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_global_filters import DashboardGlobalFilters
        from ..models.dashboard_item_permissions import DashboardItemPermissions
        from ..models.dashboard_widget import DashboardWidget

        d = dict(src_dict)
        created_at = datetime.datetime.fromisoformat(d.pop("created_at"))

        def _parse_created_by(data: object) -> None | UUID:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                created_by_type_0 = UUID(data)

                return created_by_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(None | UUID, data)

        created_by = _parse_created_by(d.pop("created_by"))

        def _parse_description(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        description = _parse_description(d.pop("description"))

        global_filters = DashboardGlobalFilters.from_dict(d.pop("global_filters"))

        id = UUID(d.pop("id"))

        is_pinned = d.pop("is_pinned")

        name = d.pop("name")

        permissions = DashboardItemPermissions.from_dict(d.pop("permissions"))

        def _parse_pinned_at(data: object) -> datetime.datetime | None:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                pinned_at_type_0 = datetime.datetime.fromisoformat(data)

                return pinned_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None, data)

        pinned_at = _parse_pinned_at(d.pop("pinned_at"))

        def _parse_template_id(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        template_id = _parse_template_id(d.pop("template_id"))

        updated_at = datetime.datetime.fromisoformat(d.pop("updated_at"))

        def _parse_updated_by(data: object) -> None | UUID:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                updated_by_type_0 = UUID(data)

                return updated_by_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(None | UUID, data)

        updated_by = _parse_updated_by(d.pop("updated_by"))

        widgets = []
        _widgets = d.pop("widgets")
        for widgets_item_data in _widgets:
            widgets_item = DashboardWidget.from_dict(widgets_item_data)

            widgets.append(widgets_item)

        dashboard = cls(
            created_at=created_at,
            created_by=created_by,
            description=description,
            global_filters=global_filters,
            id=id,
            is_pinned=is_pinned,
            name=name,
            permissions=permissions,
            pinned_at=pinned_at,
            template_id=template_id,
            updated_at=updated_at,
            updated_by=updated_by,
            widgets=widgets,
        )

        dashboard.additional_properties = d
        return dashboard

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
