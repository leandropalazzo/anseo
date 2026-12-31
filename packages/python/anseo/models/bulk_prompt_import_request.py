from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.bulk_prompt_import_request_credential_mode import (
    BulkPromptImportRequestCredentialMode,
)
from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.bulk_prompt import BulkPrompt


T = TypeVar("T", bound="BulkPromptImportRequest")


@_attrs_define
class BulkPromptImportRequest:
    """
    Attributes:
        prompts (list[BulkPrompt]):
        dry_run (bool | Unset): Validate and estimate only; nothing is written. Default: False.
        idempotency_key (str | Unset): Replaying a key with the same body returns the original result.
        credential_mode (BulkPromptImportRequestCredentialMode | Unset):  Default:
            BulkPromptImportRequestCredentialMode.MANAGED.
    """

    prompts: list[BulkPrompt]
    dry_run: bool | Unset = False
    idempotency_key: str | Unset = UNSET
    credential_mode: BulkPromptImportRequestCredentialMode | Unset = (
        BulkPromptImportRequestCredentialMode.MANAGED
    )
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        prompts = []
        for prompts_item_data in self.prompts:
            prompts_item = prompts_item_data.to_dict()
            prompts.append(prompts_item)

        dry_run = self.dry_run

        idempotency_key = self.idempotency_key

        credential_mode: str | Unset = UNSET
        if not isinstance(self.credential_mode, Unset):
            credential_mode = self.credential_mode.value

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "prompts": prompts,
            }
        )
        if dry_run is not UNSET:
            field_dict["dry_run"] = dry_run
        if idempotency_key is not UNSET:
            field_dict["idempotency_key"] = idempotency_key
        if credential_mode is not UNSET:
            field_dict["credential_mode"] = credential_mode

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.bulk_prompt import BulkPrompt

        d = dict(src_dict)
        prompts = []
        _prompts = d.pop("prompts")
        for prompts_item_data in _prompts:
            prompts_item = BulkPrompt.from_dict(prompts_item_data)

            prompts.append(prompts_item)

        dry_run = d.pop("dry_run", UNSET)

        idempotency_key = d.pop("idempotency_key", UNSET)

        _credential_mode = d.pop("credential_mode", UNSET)
        credential_mode: BulkPromptImportRequestCredentialMode | Unset
        if isinstance(_credential_mode, Unset):
            credential_mode = UNSET
        else:
            credential_mode = BulkPromptImportRequestCredentialMode(_credential_mode)

        bulk_prompt_import_request = cls(
            prompts=prompts,
            dry_run=dry_run,
            idempotency_key=idempotency_key,
            credential_mode=credential_mode,
        )

        bulk_prompt_import_request.additional_properties = d
        return bulk_prompt_import_request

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
