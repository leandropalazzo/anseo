from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define

from ..models.dashboard_create_request_template_id import (
    DashboardCreateRequestTemplateId,
)
from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.dashboard_global_filters import DashboardGlobalFilters


T = TypeVar("T", bound="DashboardCreateRequest")


@_attrs_define
class DashboardCreateRequest:
    """
    Attributes:
        description (None | str | Unset):
        global_filters (DashboardGlobalFilters | Unset):
        name (str | Unset):
        template_id (DashboardCreateRequestTemplateId | Unset):
    """

    description: None | str | Unset = UNSET
    global_filters: DashboardGlobalFilters | Unset = UNSET
    name: str | Unset = UNSET
    template_id: DashboardCreateRequestTemplateId | Unset = UNSET

    def to_dict(self) -> dict[str, Any]:
        description: None | str | Unset
        if isinstance(self.description, Unset):
            description = UNSET
        else:
            description = self.description

        global_filters: dict[str, Any] | Unset = UNSET
        if not isinstance(self.global_filters, Unset):
            global_filters = self.global_filters.to_dict()

        name = self.name

        template_id: str | Unset = UNSET
        if not isinstance(self.template_id, Unset):
            template_id = self.template_id.value

        field_dict: dict[str, Any] = {}

        field_dict.update({})
        if description is not UNSET:
            field_dict["description"] = description
        if global_filters is not UNSET:
            field_dict["global_filters"] = global_filters
        if name is not UNSET:
            field_dict["name"] = name
        if template_id is not UNSET:
            field_dict["template_id"] = template_id

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_global_filters import DashboardGlobalFilters

        d = dict(src_dict)

        def _parse_description(data: object) -> None | str | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(None | str | Unset, data)

        description = _parse_description(d.pop("description", UNSET))

        _global_filters = d.pop("global_filters", UNSET)
        global_filters: DashboardGlobalFilters | Unset
        if isinstance(_global_filters, Unset):
            global_filters = UNSET
        else:
            global_filters = DashboardGlobalFilters.from_dict(_global_filters)

        name = d.pop("name", UNSET)

        _template_id = d.pop("template_id", UNSET)
        template_id: DashboardCreateRequestTemplateId | Unset
        if isinstance(_template_id, Unset):
            template_id = UNSET
        else:
            template_id = DashboardCreateRequestTemplateId(_template_id)

        dashboard_create_request = cls(
            description=description,
            global_filters=global_filters,
            name=name,
            template_id=template_id,
        )

        return dashboard_create_request
