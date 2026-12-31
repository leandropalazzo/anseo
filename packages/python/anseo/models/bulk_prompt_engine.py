from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.bulk_prompt_engine_provider import BulkPromptEngineProvider
from ..types import UNSET, Unset

T = TypeVar("T", bound="BulkPromptEngine")


@_attrs_define
class BulkPromptEngine:
    """
    Attributes:
        provider (BulkPromptEngineProvider):
        model (str | Unset): Required for managed runs. BYO-key runs may omit it, except on openrouter, to use the
            provider's default.
        search (bool | Unset): Ask for web search or grounding. Default: False.
    """

    provider: BulkPromptEngineProvider
    model: str | Unset = UNSET
    search: bool | Unset = False
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        provider = self.provider.value

        model = self.model

        search = self.search

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "provider": provider,
            }
        )
        if model is not UNSET:
            field_dict["model"] = model
        if search is not UNSET:
            field_dict["search"] = search

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        provider = BulkPromptEngineProvider(d.pop("provider"))

        model = d.pop("model", UNSET)

        search = d.pop("search", UNSET)

        bulk_prompt_engine = cls(
            provider=provider,
            model=model,
            search=search,
        )

        bulk_prompt_engine.additional_properties = d
        return bulk_prompt_engine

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
