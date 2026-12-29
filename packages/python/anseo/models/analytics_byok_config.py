from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..types import UNSET, Unset

T = TypeVar("T", bound="AnalyticsByokConfig")


@_attrs_define
class AnalyticsByokConfig:
    """
    Attributes:
        configured (bool):
        base_url (str | Unset):
        key_hint (None | str | Unset):
        model (str | Unset):
        updated_at (datetime.datetime | Unset):
        use_managed_default (bool | Unset):
    """

    configured: bool
    base_url: str | Unset = UNSET
    key_hint: None | str | Unset = UNSET
    model: str | Unset = UNSET
    updated_at: datetime.datetime | Unset = UNSET
    use_managed_default: bool | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        configured = self.configured

        base_url = self.base_url

        key_hint: None | str | Unset
        if isinstance(self.key_hint, Unset):
            key_hint = UNSET
        else:
            key_hint = self.key_hint

        model = self.model

        updated_at: str | Unset = UNSET
        if not isinstance(self.updated_at, Unset):
            updated_at = self.updated_at.isoformat()

        use_managed_default = self.use_managed_default

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "configured": configured,
            }
        )
        if base_url is not UNSET:
            field_dict["base_url"] = base_url
        if key_hint is not UNSET:
            field_dict["key_hint"] = key_hint
        if model is not UNSET:
            field_dict["model"] = model
        if updated_at is not UNSET:
            field_dict["updated_at"] = updated_at
        if use_managed_default is not UNSET:
            field_dict["use_managed_default"] = use_managed_default

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        configured = d.pop("configured")

        base_url = d.pop("base_url", UNSET)

        def _parse_key_hint(data: object) -> None | str | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(None | str | Unset, data)

        key_hint = _parse_key_hint(d.pop("key_hint", UNSET))

        model = d.pop("model", UNSET)

        _updated_at = d.pop("updated_at", UNSET)
        updated_at: datetime.datetime | Unset
        if isinstance(_updated_at, Unset):
            updated_at = UNSET
        else:
            updated_at = datetime.datetime.fromisoformat(_updated_at)

        use_managed_default = d.pop("use_managed_default", UNSET)

        analytics_byok_config = cls(
            configured=configured,
            base_url=base_url,
            key_hint=key_hint,
            model=model,
            updated_at=updated_at,
            use_managed_default=use_managed_default,
        )

        analytics_byok_config.additional_properties = d
        return analytics_byok_config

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
