from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.upsert_byo_key_body_scope import UpsertBYOKeyBodyScope
from ..types import UNSET, Unset

T = TypeVar("T", bound="UpsertBYOKeyBody")


@_attrs_define
class UpsertBYOKeyBody:
    """
    Attributes:
        provider (str): Provider name (openai, anthropic, gemini, perplexity, grok, mistral, openrouter)
        api_key (str): Plaintext API key (8–4096 printable ASCII, no whitespace)
        scope (UpsertBYOKeyBodyScope | Unset): Key scope: `project` (default) scopes to this project; `organization`
            applies org-wide as a default.
    """

    provider: str
    api_key: str
    scope: UpsertBYOKeyBodyScope | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        provider = self.provider

        api_key = self.api_key

        scope: str | Unset = UNSET
        if not isinstance(self.scope, Unset):
            scope = self.scope.value

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "provider": provider,
                "api_key": api_key,
            }
        )
        if scope is not UNSET:
            field_dict["scope"] = scope

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        provider = d.pop("provider")

        api_key = d.pop("api_key")

        _scope = d.pop("scope", UNSET)
        scope: UpsertBYOKeyBodyScope | Unset
        if isinstance(_scope, Unset):
            scope = UNSET
        else:
            scope = UpsertBYOKeyBodyScope(_scope)

        upsert_byo_key_body = cls(
            provider=provider,
            api_key=api_key,
            scope=scope,
        )

        upsert_byo_key_body.additional_properties = d
        return upsert_byo_key_body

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
