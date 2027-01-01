from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.operator_stripe_replay_result_replay_outcome import (
    OperatorStripeReplayResultReplayOutcome,
)

T = TypeVar("T", bound="OperatorStripeReplayResultReplay")


@_attrs_define
class OperatorStripeReplayResultReplay:
    """
    Attributes:
        actor (str):
        failure_reason (None | str): A fixed code for `failed`, `ignored_stale` and `ignored_unhandled`. Null for the
            other outcomes.
        id (UUID):
        outcome (OperatorStripeReplayResultReplayOutcome):
        reason (str):
    """

    actor: str
    failure_reason: None | str
    id: UUID
    outcome: OperatorStripeReplayResultReplayOutcome
    reason: str
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        actor = self.actor

        failure_reason: None | str
        failure_reason = self.failure_reason

        id = str(self.id)

        outcome = self.outcome.value

        reason = self.reason

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "actor": actor,
                "failure_reason": failure_reason,
                "id": id,
                "outcome": outcome,
                "reason": reason,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        actor = d.pop("actor")

        def _parse_failure_reason(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        failure_reason = _parse_failure_reason(d.pop("failure_reason"))

        id = UUID(d.pop("id"))

        outcome = OperatorStripeReplayResultReplayOutcome(d.pop("outcome"))

        reason = d.pop("reason")

        operator_stripe_replay_result_replay = cls(
            actor=actor,
            failure_reason=failure_reason,
            id=id,
            outcome=outcome,
            reason=reason,
        )

        operator_stripe_replay_result_replay.additional_properties = d
        return operator_stripe_replay_result_replay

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
