from http import HTTPStatus
from typing import Any
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.bulk_prompt_import_request import BulkPromptImportRequest
from ...models.bulk_prompt_import_response import BulkPromptImportResponse
from ...models.bulk_validation_error import BulkValidationError
from ...models.error import Error
from ...types import UNSET, Response, Unset


def _get_kwargs(
    project_id: UUID,
    *,
    body: BulkPromptImportRequest,
    x_anseo_project: str | Unset = UNSET,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    if not isinstance(x_anseo_project, Unset):
        headers["X-Anseo-Project"] = x_anseo_project

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/v1/projects/{project_id}/prompts/bulk".format(
            project_id=quote(str(project_id), safe=""),
        ),
    }

    _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> BulkPromptImportResponse | BulkValidationError | Error | None:
    if response.status_code == 200:
        response_200 = BulkPromptImportResponse.from_dict(response.json())

        return response_200

    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 403:
        response_403 = Error.from_dict(response.json())

        return response_403

    if response.status_code == 404:
        response_404 = Error.from_dict(response.json())

        return response_404

    if response.status_code == 409:
        response_409 = Error.from_dict(response.json())

        return response_409

    if response.status_code == 422:
        response_422 = BulkValidationError.from_dict(response.json())

        return response_422

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[BulkPromptImportResponse | BulkValidationError | Error]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: BulkPromptImportRequest,
    x_anseo_project: str | Unset = UNSET,
) -> Response[BulkPromptImportResponse | BulkValidationError | Error]:
    """Story 61.1: import up to 100 tracked prompts on cadence schedules, or estimate their monthly run
    credits.

     All or nothing: every item is validated before anything is written. Importing runs no prompt; runs
    happen at the UTC slots of the bulk-<cadence> schedules (daily 00:00, 2x_week Monday and Thursday
    00:00, weekly Monday 00:00), each through the run credit gate.

    Args:
        project_id (UUID):
        x_anseo_project (str | Unset):
        body (BulkPromptImportRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[BulkPromptImportResponse | BulkValidationError | Error]
    """

    kwargs = _get_kwargs(
        project_id=project_id,
        body=body,
        x_anseo_project=x_anseo_project,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: BulkPromptImportRequest,
    x_anseo_project: str | Unset = UNSET,
) -> BulkPromptImportResponse | BulkValidationError | Error | None:
    """Story 61.1: import up to 100 tracked prompts on cadence schedules, or estimate their monthly run
    credits.

     All or nothing: every item is validated before anything is written. Importing runs no prompt; runs
    happen at the UTC slots of the bulk-<cadence> schedules (daily 00:00, 2x_week Monday and Thursday
    00:00, weekly Monday 00:00), each through the run credit gate.

    Args:
        project_id (UUID):
        x_anseo_project (str | Unset):
        body (BulkPromptImportRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        BulkPromptImportResponse | BulkValidationError | Error
    """

    return sync_detailed(
        project_id=project_id,
        client=client,
        body=body,
        x_anseo_project=x_anseo_project,
    ).parsed


async def asyncio_detailed(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: BulkPromptImportRequest,
    x_anseo_project: str | Unset = UNSET,
) -> Response[BulkPromptImportResponse | BulkValidationError | Error]:
    """Story 61.1: import up to 100 tracked prompts on cadence schedules, or estimate their monthly run
    credits.

     All or nothing: every item is validated before anything is written. Importing runs no prompt; runs
    happen at the UTC slots of the bulk-<cadence> schedules (daily 00:00, 2x_week Monday and Thursday
    00:00, weekly Monday 00:00), each through the run credit gate.

    Args:
        project_id (UUID):
        x_anseo_project (str | Unset):
        body (BulkPromptImportRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[BulkPromptImportResponse | BulkValidationError | Error]
    """

    kwargs = _get_kwargs(
        project_id=project_id,
        body=body,
        x_anseo_project=x_anseo_project,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: BulkPromptImportRequest,
    x_anseo_project: str | Unset = UNSET,
) -> BulkPromptImportResponse | BulkValidationError | Error | None:
    """Story 61.1: import up to 100 tracked prompts on cadence schedules, or estimate their monthly run
    credits.

     All or nothing: every item is validated before anything is written. Importing runs no prompt; runs
    happen at the UTC slots of the bulk-<cadence> schedules (daily 00:00, 2x_week Monday and Thursday
    00:00, weekly Monday 00:00), each through the run credit gate.

    Args:
        project_id (UUID):
        x_anseo_project (str | Unset):
        body (BulkPromptImportRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        BulkPromptImportResponse | BulkValidationError | Error
    """

    return (
        await asyncio_detailed(
            project_id=project_id,
            client=client,
            body=body,
            x_anseo_project=x_anseo_project,
        )
    ).parsed
