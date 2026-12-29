from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.create_schedule_request_credential_mode import (
    CreateScheduleRequestCredentialMode,
)
from ..types import UNSET, Unset

T = TypeVar("T", bound="CreateScheduleRequest")


@_attrs_define
class CreateScheduleRequest:
    """Story 10.4 — declare a new schedule.

    Attributes:
        name (str):
        cron (str):
        prompts (list[str]):
        providers (list[str]):
        debounce_minutes (int | Unset):
        allow_expensive (bool | Unset):
        credential_mode (CreateScheduleRequestCredentialMode | Unset): Story 60.3 — `auto` | `managed` | `byo_key`.
            Defaults to `auto` when omitted.
    """

    name: str
    cron: str
    prompts: list[str]
    providers: list[str]
    debounce_minutes: int | Unset = UNSET
    allow_expensive: bool | Unset = UNSET
    credential_mode: CreateScheduleRequestCredentialMode | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        name = self.name

        cron = self.cron

        prompts = self.prompts

        providers = self.providers

        debounce_minutes = self.debounce_minutes

        allow_expensive = self.allow_expensive

        credential_mode: str | Unset = UNSET
        if not isinstance(self.credential_mode, Unset):
            credential_mode = self.credential_mode.value

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "name": name,
                "cron": cron,
                "prompts": prompts,
                "providers": providers,
            }
        )
        if debounce_minutes is not UNSET:
            field_dict["debounce_minutes"] = debounce_minutes
        if allow_expensive is not UNSET:
            field_dict["allow_expensive"] = allow_expensive
        if credential_mode is not UNSET:
            field_dict["credential_mode"] = credential_mode

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        name = d.pop("name")

        cron = d.pop("cron")

        prompts = cast(list[str], d.pop("prompts"))

        providers = cast(list[str], d.pop("providers"))

        debounce_minutes = d.pop("debounce_minutes", UNSET)

        allow_expensive = d.pop("allow_expensive", UNSET)

        _credential_mode = d.pop("credential_mode", UNSET)
        credential_mode: CreateScheduleRequestCredentialMode | Unset
        if isinstance(_credential_mode, Unset):
            credential_mode = UNSET
        else:
            credential_mode = CreateScheduleRequestCredentialMode(_credential_mode)

        create_schedule_request = cls(
            name=name,
            cron=cron,
            prompts=prompts,
            providers=providers,
            debounce_minutes=debounce_minutes,
            allow_expensive=allow_expensive,
            credential_mode=credential_mode,
        )

        create_schedule_request.additional_properties = d
        return create_schedule_request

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
