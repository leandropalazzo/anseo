from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.dashboard_share_link import DashboardShareLink


T = TypeVar("T", bound="DashboardShareLinkList")


@_attrs_define
class DashboardShareLinkList:
    """
    Attributes:
        share_links (list[DashboardShareLink]):
    """

    share_links: list[DashboardShareLink]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        share_links = []
        for share_links_item_data in self.share_links:
            share_links_item = share_links_item_data.to_dict()
            share_links.append(share_links_item)

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "share_links": share_links,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_share_link import DashboardShareLink

        d = dict(src_dict)
        share_links = []
        _share_links = d.pop("share_links")
        for share_links_item_data in _share_links:
            share_links_item = DashboardShareLink.from_dict(share_links_item_data)

            share_links.append(share_links_item)

        dashboard_share_link_list = cls(
            share_links=share_links,
        )

        dashboard_share_link_list.additional_properties = d
        return dashboard_share_link_list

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
