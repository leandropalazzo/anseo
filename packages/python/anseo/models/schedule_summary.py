from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.schedule_summary_credential_mode import ScheduleSummaryCredentialMode
from ..types import UNSET, Unset

T = TypeVar("T", bound="ScheduleSummary")


@_attrs_define
class ScheduleSummary:
    """Story 10.4 — a declared schedule with its latest tick metadata.

    Attributes:
        id (UUID):
        name (str):
        cron (str):
        prompts (list[str]):
        providers (list[str]):
        debounce_minutes (int):
        paused (bool):
        created_at (datetime.datetime):
        credential_mode (ScheduleSummaryCredentialMode): Story 60.3 — Hosted: `auto` (default) uses the org's stored BYO
            key when present (Agency/Enterprise only), otherwise managed; on any other plan a run whose provider has a
            stored BYO key is recorded as failed. `managed` forces managed pricing regardless of any stored BYO key.
            `byo_key` requires a stored BYO key (Agency/Enterprise only); on any other plan, or with no key stored, the run
            is recorded as failed.
        projected_monthly_usd (float | None | Unset):
        projection_acknowledged_at (datetime.datetime | None | Unset):
        last_tick_at (datetime.datetime | None | Unset):
        last_tick_status (None | str | Unset):
    """

    id: UUID
    name: str
    cron: str
    prompts: list[str]
    providers: list[str]
    debounce_minutes: int
    paused: bool
    created_at: datetime.datetime
    credential_mode: ScheduleSummaryCredentialMode
    projected_monthly_usd: float | None | Unset = UNSET
    projection_acknowledged_at: datetime.datetime | None | Unset = UNSET
    last_tick_at: datetime.datetime | None | Unset = UNSET
    last_tick_status: None | str | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        id = str(self.id)

        name = self.name

        cron = self.cron

        prompts = self.prompts

        providers = self.providers

        debounce_minutes = self.debounce_minutes

        paused = self.paused

        created_at = self.created_at.isoformat()

        credential_mode = self.credential_mode.value

        projected_monthly_usd: float | None | Unset
        if isinstance(self.projected_monthly_usd, Unset):
            projected_monthly_usd = UNSET
        else:
            projected_monthly_usd = self.projected_monthly_usd

        projection_acknowledged_at: None | str | Unset
        if isinstance(self.projection_acknowledged_at, Unset):
            projection_acknowledged_at = UNSET
        elif isinstance(self.projection_acknowledged_at, datetime.datetime):
            projection_acknowledged_at = self.projection_acknowledged_at.isoformat()
        else:
            projection_acknowledged_at = self.projection_acknowledged_at

        last_tick_at: None | str | Unset
        if isinstance(self.last_tick_at, Unset):
            last_tick_at = UNSET
        elif isinstance(self.last_tick_at, datetime.datetime):
            last_tick_at = self.last_tick_at.isoformat()
        else:
            last_tick_at = self.last_tick_at

        last_tick_status: None | str | Unset
        if isinstance(self.last_tick_status, Unset):
            last_tick_status = UNSET
        else:
            last_tick_status = self.last_tick_status

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "id": id,
                "name": name,
                "cron": cron,
                "prompts": prompts,
                "providers": providers,
                "debounce_minutes": debounce_minutes,
                "paused": paused,
                "created_at": created_at,
                "credential_mode": credential_mode,
            }
        )
        if projected_monthly_usd is not UNSET:
            field_dict["projected_monthly_usd"] = projected_monthly_usd
        if projection_acknowledged_at is not UNSET:
            field_dict["projection_acknowledged_at"] = projection_acknowledged_at
        if last_tick_at is not UNSET:
            field_dict["last_tick_at"] = last_tick_at
        if last_tick_status is not UNSET:
            field_dict["last_tick_status"] = last_tick_status

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        id = UUID(d.pop("id"))

        name = d.pop("name")

        cron = d.pop("cron")

        prompts = cast(list[str], d.pop("prompts"))

        providers = cast(list[str], d.pop("providers"))

        debounce_minutes = d.pop("debounce_minutes")

        paused = d.pop("paused")

        created_at = datetime.datetime.fromisoformat(d.pop("created_at"))

        credential_mode = ScheduleSummaryCredentialMode(d.pop("credential_mode"))

        def _parse_projected_monthly_usd(data: object) -> float | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(float | None | Unset, data)

        projected_monthly_usd = _parse_projected_monthly_usd(
            d.pop("projected_monthly_usd", UNSET)
        )

        def _parse_projection_acknowledged_at(
            data: object,
        ) -> datetime.datetime | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                projection_acknowledged_at_type_0 = datetime.datetime.fromisoformat(
                    data
                )

                return projection_acknowledged_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None | Unset, data)

        projection_acknowledged_at = _parse_projection_acknowledged_at(
            d.pop("projection_acknowledged_at", UNSET)
        )

        def _parse_last_tick_at(data: object) -> datetime.datetime | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                last_tick_at_type_0 = datetime.datetime.fromisoformat(data)

                return last_tick_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None | Unset, data)

        last_tick_at = _parse_last_tick_at(d.pop("last_tick_at", UNSET))

        def _parse_last_tick_status(data: object) -> None | str | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(None | str | Unset, data)

        last_tick_status = _parse_last_tick_status(d.pop("last_tick_status", UNSET))

        schedule_summary = cls(
            id=id,
            name=name,
            cron=cron,
            prompts=prompts,
            providers=providers,
            debounce_minutes=debounce_minutes,
            paused=paused,
            created_at=created_at,
            credential_mode=credential_mode,
            projected_monthly_usd=projected_monthly_usd,
            projection_acknowledged_at=projection_acknowledged_at,
            last_tick_at=last_tick_at,
            last_tick_status=last_tick_status,
        )

        schedule_summary.additional_properties = d
        return schedule_summary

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
