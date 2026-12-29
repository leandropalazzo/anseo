from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.update_schedule_request_credential_mode import (
    UpdateScheduleRequestCredentialMode,
)
from ..types import UNSET, Unset

T = TypeVar("T", bound="UpdateScheduleRequest")


@_attrs_define
class UpdateScheduleRequest:
    """Story 10.4 — update a schedule's paused state, projection ack, or credential mode.

    Attributes:
        paused (bool | None | Unset):
        acknowledge_projection (bool | None | Unset):
        credential_mode (UpdateScheduleRequestCredentialMode | Unset): Story 60.3 — `auto` | `managed` | `byo_key`.
            Defaults to `auto` when omitted.
    """

    paused: bool | None | Unset = UNSET
    acknowledge_projection: bool | None | Unset = UNSET
    credential_mode: UpdateScheduleRequestCredentialMode | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        paused: bool | None | Unset
        if isinstance(self.paused, Unset):
            paused = UNSET
        else:
            paused = self.paused

        acknowledge_projection: bool | None | Unset
        if isinstance(self.acknowledge_projection, Unset):
            acknowledge_projection = UNSET
        else:
            acknowledge_projection = self.acknowledge_projection

        credential_mode: str | Unset = UNSET
        if not isinstance(self.credential_mode, Unset):
            credential_mode = self.credential_mode.value

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update({})
        if paused is not UNSET:
            field_dict["paused"] = paused
        if acknowledge_projection is not UNSET:
            field_dict["acknowledge_projection"] = acknowledge_projection
        if credential_mode is not UNSET:
            field_dict["credential_mode"] = credential_mode

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)

        def _parse_paused(data: object) -> bool | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(bool | None | Unset, data)

        paused = _parse_paused(d.pop("paused", UNSET))

        def _parse_acknowledge_projection(data: object) -> bool | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(bool | None | Unset, data)

        acknowledge_projection = _parse_acknowledge_projection(
            d.pop("acknowledge_projection", UNSET)
        )

        _credential_mode = d.pop("credential_mode", UNSET)
        credential_mode: UpdateScheduleRequestCredentialMode | Unset
        if isinstance(_credential_mode, Unset):
            credential_mode = UNSET
        else:
            credential_mode = UpdateScheduleRequestCredentialMode(_credential_mode)

        update_schedule_request = cls(
            paused=paused,
            acknowledge_projection=acknowledge_projection,
            credential_mode=credential_mode,
        )

        update_schedule_request.additional_properties = d
        return update_schedule_request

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
