from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.operator_org_credits import OperatorOrgCredits


T = TypeVar("T", bound="OperatorOrgCreditsPage")


@_attrs_define
class OperatorOrgCreditsPage:
    """
    Attributes:
        next_cursor (None | str): Pass as `cursor` to read the next page. Set whenever this page is full, so the next
            page can be empty.
        organizations (list[OperatorOrgCredits]):
    """

    next_cursor: None | str
    organizations: list[OperatorOrgCredits]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        next_cursor: None | str
        next_cursor = self.next_cursor

        organizations = []
        for organizations_item_data in self.organizations:
            organizations_item = organizations_item_data.to_dict()
            organizations.append(organizations_item)

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "next_cursor": next_cursor,
                "organizations": organizations,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.operator_org_credits import OperatorOrgCredits

        d = dict(src_dict)

        def _parse_next_cursor(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        next_cursor = _parse_next_cursor(d.pop("next_cursor"))

        organizations = []
        _organizations = d.pop("organizations")
        for organizations_item_data in _organizations:
            organizations_item = OperatorOrgCredits.from_dict(organizations_item_data)

            organizations.append(organizations_item)

        operator_org_credits_page = cls(
            next_cursor=next_cursor,
            organizations=organizations,
        )

        operator_org_credits_page.additional_properties = d
        return operator_org_credits_page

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
