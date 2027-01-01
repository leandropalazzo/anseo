from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.operator_stripe_event_attempt_kind import OperatorStripeEventAttemptKind
from ..models.operator_stripe_event_attempt_outcome import (
    OperatorStripeEventAttemptOutcome,
)

T = TypeVar("T", bound="OperatorStripeEventAttempt")


@_attrs_define
class OperatorStripeEventAttempt:
    """
    Attributes:
        actor (None | str): The operator who replayed the event. Null for a delivery.
        failure_reason (None | str): A fixed code for `failed`, `ignored_stale` and `ignored_unhandled`. Null for the
            other outcomes.
        finished_at (datetime.datetime | None): Null while no result is recorded.
        id (UUID):
        kind (OperatorStripeEventAttemptKind):
        outcome (OperatorStripeEventAttemptOutcome): `received` means that no result is recorded: the attempt is
            running, was interrupted, or its result could not be written.
        reason (None | str): Why the event was replayed. Null for a delivery.
        started_at (datetime.datetime):
    """

    actor: None | str
    failure_reason: None | str
    finished_at: datetime.datetime | None
    id: UUID
    kind: OperatorStripeEventAttemptKind
    outcome: OperatorStripeEventAttemptOutcome
    reason: None | str
    started_at: datetime.datetime
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        actor: None | str
        actor = self.actor

        failure_reason: None | str
        failure_reason = self.failure_reason

        finished_at: None | str
        if isinstance(self.finished_at, datetime.datetime):
            finished_at = self.finished_at.isoformat()
        else:
            finished_at = self.finished_at

        id = str(self.id)

        kind = self.kind.value

        outcome = self.outcome.value

        reason: None | str
        reason = self.reason

        started_at = self.started_at.isoformat()

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "actor": actor,
                "failure_reason": failure_reason,
                "finished_at": finished_at,
                "id": id,
                "kind": kind,
                "outcome": outcome,
                "reason": reason,
                "started_at": started_at,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)

        def _parse_actor(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        actor = _parse_actor(d.pop("actor"))

        def _parse_failure_reason(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        failure_reason = _parse_failure_reason(d.pop("failure_reason"))

        def _parse_finished_at(data: object) -> datetime.datetime | None:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                finished_at_type_0 = datetime.datetime.fromisoformat(data)

                return finished_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None, data)

        finished_at = _parse_finished_at(d.pop("finished_at"))

        id = UUID(d.pop("id"))

        kind = OperatorStripeEventAttemptKind(d.pop("kind"))

        outcome = OperatorStripeEventAttemptOutcome(d.pop("outcome"))

        def _parse_reason(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        reason = _parse_reason(d.pop("reason"))

        started_at = datetime.datetime.fromisoformat(d.pop("started_at"))

        operator_stripe_event_attempt = cls(
            actor=actor,
            failure_reason=failure_reason,
            finished_at=finished_at,
            id=id,
            kind=kind,
            outcome=outcome,
            reason=reason,
            started_at=started_at,
        )

        operator_stripe_event_attempt.additional_properties = d
        return operator_stripe_event_attempt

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
