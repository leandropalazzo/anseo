from http import HTTPStatus
from typing import Any
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.dashboard_widget import DashboardWidget
from ...models.dashboard_widget_update_request import DashboardWidgetUpdateRequest
from ...models.error import Error
from ...types import UNSET, Response, Unset


def _get_kwargs(
    id: UUID,
    widget_id: UUID,
    *,
    body: DashboardWidgetUpdateRequest,
    x_anseo_project: str | Unset = UNSET,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    if not isinstance(x_anseo_project, Unset):
        headers["X-Anseo-Project"] = x_anseo_project

    _kwargs: dict[str, Any] = {
        "method": "patch",
        "url": "/v1/dashboards/{id}/widgets/{widget_id}".format(
            id=quote(str(id), safe=""),
            widget_id=quote(str(widget_id), safe=""),
        ),
    }

    _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> DashboardWidget | Error | None:
    if response.status_code == 200:
        response_200 = DashboardWidget.from_dict(response.json())

        return response_200

    if response.status_code == 400:
        response_400 = Error.from_dict(response.json())

        return response_400

    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 403:
        response_403 = Error.from_dict(response.json())

        return response_403

    if response.status_code == 404:
        response_404 = Error.from_dict(response.json())

        return response_404

    if response.status_code == 413:
        response_413 = Error.from_dict(response.json())

        return response_413

    if response.status_code == 422:
        response_422 = Error.from_dict(response.json())

        return response_422

    if response.status_code == 500:
        response_500 = Error.from_dict(response.json())

        return response_500

    if response.status_code == 503:
        response_503 = Error.from_dict(response.json())

        return response_503

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[DashboardWidget | Error]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    id: UUID,
    widget_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: DashboardWidgetUpdateRequest,
    x_anseo_project: str | Unset = UNSET,
) -> Response[DashboardWidget | Error]:
    """Change a widget's title, parameters, options or position.

     Also served at `/api/v1/dashboards/{id}/widgets/{widget_id}` with identical authentication and
    schemas.

    Args:
        id (UUID):
        widget_id (UUID):
        x_anseo_project (str | Unset):
        body (DashboardWidgetUpdateRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[DashboardWidget | Error]
    """

    kwargs = _get_kwargs(
        id=id,
        widget_id=widget_id,
        body=body,
        x_anseo_project=x_anseo_project,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    id: UUID,
    widget_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: DashboardWidgetUpdateRequest,
    x_anseo_project: str | Unset = UNSET,
) -> DashboardWidget | Error | None:
    """Change a widget's title, parameters, options or position.

     Also served at `/api/v1/dashboards/{id}/widgets/{widget_id}` with identical authentication and
    schemas.

    Args:
        id (UUID):
        widget_id (UUID):
        x_anseo_project (str | Unset):
        body (DashboardWidgetUpdateRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        DashboardWidget | Error
    """

    return sync_detailed(
        id=id,
        widget_id=widget_id,
        client=client,
        body=body,
        x_anseo_project=x_anseo_project,
    ).parsed


async def asyncio_detailed(
    id: UUID,
    widget_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: DashboardWidgetUpdateRequest,
    x_anseo_project: str | Unset = UNSET,
) -> Response[DashboardWidget | Error]:
    """Change a widget's title, parameters, options or position.

     Also served at `/api/v1/dashboards/{id}/widgets/{widget_id}` with identical authentication and
    schemas.

    Args:
        id (UUID):
        widget_id (UUID):
        x_anseo_project (str | Unset):
        body (DashboardWidgetUpdateRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[DashboardWidget | Error]
    """

    kwargs = _get_kwargs(
        id=id,
        widget_id=widget_id,
        body=body,
        x_anseo_project=x_anseo_project,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    id: UUID,
    widget_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: DashboardWidgetUpdateRequest,
    x_anseo_project: str | Unset = UNSET,
) -> DashboardWidget | Error | None:
    """Change a widget's title, parameters, options or position.

     Also served at `/api/v1/dashboards/{id}/widgets/{widget_id}` with identical authentication and
    schemas.

    Args:
        id (UUID):
        widget_id (UUID):
        x_anseo_project (str | Unset):
        body (DashboardWidgetUpdateRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        DashboardWidget | Error
    """

    return (
        await asyncio_detailed(
            id=id,
            widget_id=widget_id,
            client=client,
            body=body,
            x_anseo_project=x_anseo_project,
        )
    ).parsed
