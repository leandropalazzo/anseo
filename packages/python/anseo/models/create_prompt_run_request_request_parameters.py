from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="CreatePromptRunRequestRequestParameters")


@_attrs_define
class CreatePromptRunRequestRequestParameters:
    """Optional provider parameters. Only numeric temperature, top_p and seed, max_tokens (also max_output_tokens or
    maxOutputTokens; capped at 1024) and the web_search or grounding switches are forwarded; other keys are ignored. A
    search tool in `tools` or a google_search key turns search on, but `tools` itself is never forwarded. Search is
    billed at the search tier and rejected for models without one.

    """

    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        create_prompt_run_request_request_parameters = cls()

        create_prompt_run_request_request_parameters.additional_properties = d
        return create_prompt_run_request_request_parameters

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
