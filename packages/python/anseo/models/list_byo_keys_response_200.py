from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.list_byo_keys_response_200_keys_item import (
        ListBYOKeysResponse200KeysItem,
    )


T = TypeVar("T", bound="ListBYOKeysResponse200")


@_attrs_define
class ListBYOKeysResponse200:
    """
    Attributes:
        keys (list[ListBYOKeysResponse200KeysItem] | Unset):
        usable_on_plan (bool | Unset): `false` when the organization's plan does not include own keys: the listed keys
            are stored but not used. Absent on the Agency and Enterprise plans.
    """

    keys: list[ListBYOKeysResponse200KeysItem] | Unset = UNSET
    usable_on_plan: bool | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        keys: list[dict[str, Any]] | Unset = UNSET
        if not isinstance(self.keys, Unset):
            keys = []
            for keys_item_data in self.keys:
                keys_item = keys_item_data.to_dict()
                keys.append(keys_item)

        usable_on_plan = self.usable_on_plan

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update({})
        if keys is not UNSET:
            field_dict["keys"] = keys
        if usable_on_plan is not UNSET:
            field_dict["usable_on_plan"] = usable_on_plan

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.list_byo_keys_response_200_keys_item import (
            ListBYOKeysResponse200KeysItem,
        )

        d = dict(src_dict)
        _keys = d.pop("keys", UNSET)
        keys: list[ListBYOKeysResponse200KeysItem] | Unset = UNSET
        if _keys is not UNSET:
            keys = []
            for keys_item_data in _keys:
                keys_item = ListBYOKeysResponse200KeysItem.from_dict(keys_item_data)

                keys.append(keys_item)

        usable_on_plan = d.pop("usable_on_plan", UNSET)

        list_byo_keys_response_200 = cls(
            keys=keys,
            usable_on_plan=usable_on_plan,
        )

        list_byo_keys_response_200.additional_properties = d
        return list_byo_keys_response_200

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
