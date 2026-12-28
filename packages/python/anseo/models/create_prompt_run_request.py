from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.create_prompt_run_request_credential_mode import (
    CreatePromptRunRequestCredentialMode,
)
from ..models.create_prompt_run_request_provider import CreatePromptRunRequestProvider
from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.create_prompt_run_request_request_parameters import (
        CreatePromptRunRequestRequestParameters,
    )


T = TypeVar("T", bound="CreatePromptRunRequest")


@_attrs_define
class CreatePromptRunRequest:
    """
    Attributes:
        prompt_name (str): Slug-safe prompt identifier declared in anseo.yaml.
        provider (CreatePromptRunRequestProvider):
        credential_mode (CreatePromptRunRequestCredentialMode | Unset): `auto` (default, same as omitting this field)
            uses the org's stored BYO key when present (Agency/Enterprise only), otherwise falls back to managed pricing;
            fails closed if a stored BYO key exists but the org's plan was downgraded. `managed` forces managed pricing
            regardless of any stored BYO key. `byo_key` explicitly requires the org's stored BYO key (Agency/Enterprise
            only); fails if no key is stored.
        request_parameters (CreatePromptRunRequestRequestParameters | Unset): Optional provider parameters. Only numeric
            temperature, top_p and seed, max_tokens (also max_output_tokens or maxOutputTokens; capped at 1024) and the
            web_search or grounding switches are forwarded; other keys are ignored. A search tool in `tools` or a
            google_search key turns search on, but `tools` itself is never forwarded. Search is billed at the search tier
            and rejected for models without one.
        triggered_by (None | str | Unset):
    """

    prompt_name: str
    provider: CreatePromptRunRequestProvider
    credential_mode: CreatePromptRunRequestCredentialMode | Unset = UNSET
    request_parameters: CreatePromptRunRequestRequestParameters | Unset = UNSET
    triggered_by: None | str | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        prompt_name = self.prompt_name

        provider = self.provider.value

        credential_mode: str | Unset = UNSET
        if not isinstance(self.credential_mode, Unset):
            credential_mode = self.credential_mode.value

        request_parameters: dict[str, Any] | Unset = UNSET
        if not isinstance(self.request_parameters, Unset):
            request_parameters = self.request_parameters.to_dict()

        triggered_by: None | str | Unset
        if isinstance(self.triggered_by, Unset):
            triggered_by = UNSET
        else:
            triggered_by = self.triggered_by

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "prompt_name": prompt_name,
                "provider": provider,
            }
        )
        if credential_mode is not UNSET:
            field_dict["credential_mode"] = credential_mode
        if request_parameters is not UNSET:
            field_dict["request_parameters"] = request_parameters
        if triggered_by is not UNSET:
            field_dict["triggered_by"] = triggered_by

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.create_prompt_run_request_request_parameters import (
            CreatePromptRunRequestRequestParameters,
        )

        d = dict(src_dict)
        prompt_name = d.pop("prompt_name")

        provider = CreatePromptRunRequestProvider(d.pop("provider"))

        _credential_mode = d.pop("credential_mode", UNSET)
        credential_mode: CreatePromptRunRequestCredentialMode | Unset
        if isinstance(_credential_mode, Unset):
            credential_mode = UNSET
        else:
            credential_mode = CreatePromptRunRequestCredentialMode(_credential_mode)

        _request_parameters = d.pop("request_parameters", UNSET)
        request_parameters: CreatePromptRunRequestRequestParameters | Unset
        if isinstance(_request_parameters, Unset):
            request_parameters = UNSET
        else:
            request_parameters = CreatePromptRunRequestRequestParameters.from_dict(
                _request_parameters
            )

        def _parse_triggered_by(data: object) -> None | str | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(None | str | Unset, data)

        triggered_by = _parse_triggered_by(d.pop("triggered_by", UNSET))

        create_prompt_run_request = cls(
            prompt_name=prompt_name,
            provider=provider,
            credential_mode=credential_mode,
            request_parameters=request_parameters,
            triggered_by=triggered_by,
        )

        create_prompt_run_request.additional_properties = d
        return create_prompt_run_request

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
