from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.funnel_stats_activation_state import FunnelStatsActivationState
from ..models.funnel_stats_telemetry_mode import FunnelStatsTelemetryMode
from ..types import UNSET, Unset

T = TypeVar("T", bound="FunnelStats")


@_attrs_define
class FunnelStats:
    """Story 37.14 — activation funnel of the whole instance, computed on every request. The figures stay on the instance:
    they are returned to the caller and sent nowhere. Returned with 200 once the request has passed the API-key check
    and the project check. When the figures could then not be read from the database, `error` is present, every figure
    is null and activation_state is needs_setup.

        Attributes:
            activation_state (FunnelStatsActivationState): The same value, by the same rules, as `activation_state` of GET
                /v1/setup/status.
            first_live_run_at (datetime.datetime | None): Start of the earliest run that succeeded, was answered by a real
                provider call (source `live`), did not use the example prompt `anseo init` scaffolds, and belongs to a project
                whose brand is not the scaffold's placeholder. Null when there is none.
            init_at (datetime.datetime | None): When the instance was initialised: the earliest anseo_sentinel row. Null
                when there is no such row or table, because `anseo init` has not run against this database. `anseo init
                --reinit` replaces the row.
            seconds_to_first_run (int | None): Whole seconds from init_at to first_live_run_at. Zero when the run is older
                than init_at; null when either is null.
            telemetry_mode (FunnelStatsTelemetryMode): Always `local`.
            error (str | Unset): Present only when the database could not be read. The null figures then mean unknown, not
                "nothing yet".
    """

    activation_state: FunnelStatsActivationState
    first_live_run_at: datetime.datetime | None
    init_at: datetime.datetime | None
    seconds_to_first_run: int | None
    telemetry_mode: FunnelStatsTelemetryMode
    error: str | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        activation_state = self.activation_state.value

        first_live_run_at: None | str
        if isinstance(self.first_live_run_at, datetime.datetime):
            first_live_run_at = self.first_live_run_at.isoformat()
        else:
            first_live_run_at = self.first_live_run_at

        init_at: None | str
        if isinstance(self.init_at, datetime.datetime):
            init_at = self.init_at.isoformat()
        else:
            init_at = self.init_at

        seconds_to_first_run: int | None
        seconds_to_first_run = self.seconds_to_first_run

        telemetry_mode = self.telemetry_mode.value

        error = self.error

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "activation_state": activation_state,
                "first_live_run_at": first_live_run_at,
                "init_at": init_at,
                "seconds_to_first_run": seconds_to_first_run,
                "telemetry_mode": telemetry_mode,
            }
        )
        if error is not UNSET:
            field_dict["error"] = error

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        activation_state = FunnelStatsActivationState(d.pop("activation_state"))

        def _parse_first_live_run_at(data: object) -> datetime.datetime | None:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                first_live_run_at_type_0 = datetime.datetime.fromisoformat(data)

                return first_live_run_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None, data)

        first_live_run_at = _parse_first_live_run_at(d.pop("first_live_run_at"))

        def _parse_init_at(data: object) -> datetime.datetime | None:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                init_at_type_0 = datetime.datetime.fromisoformat(data)

                return init_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None, data)

        init_at = _parse_init_at(d.pop("init_at"))

        def _parse_seconds_to_first_run(data: object) -> int | None:
            if data is None:
                return data
            return cast(int | None, data)

        seconds_to_first_run = _parse_seconds_to_first_run(
            d.pop("seconds_to_first_run")
        )

        telemetry_mode = FunnelStatsTelemetryMode(d.pop("telemetry_mode"))

        error = d.pop("error", UNSET)

        funnel_stats = cls(
            activation_state=activation_state,
            first_live_run_at=first_live_run_at,
            init_at=init_at,
            seconds_to_first_run=seconds_to_first_run,
            telemetry_mode=telemetry_mode,
            error=error,
        )

        funnel_stats.additional_properties = d
        return funnel_stats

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
