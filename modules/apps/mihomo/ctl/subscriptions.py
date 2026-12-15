import json
import os
import stat
import tempfile
from contextlib import contextmanager
from pathlib import Path
from typing import TypedDict
from urllib.parse import urlsplit

from errors import ControlError
from paths import require_root_owned


class Subscription(TypedDict):
    id: int
    name: str
    url: str


class SubscriptionRegistry(TypedDict):
    next_id: int
    active_id: int | None
    subscriptions: list[Subscription]


def check_url(url, *, allow_legacy_port=False):
    invalid_url = "请输入有效的 HTTPS 地址，不要包含用户名、密码或空白字符。"
    try:
        parsed = urlsplit(url)
        valid = parsed.scheme == "https" and parsed.hostname and parsed.username is None
    except ValueError:
        raise ControlError(invalid_url) from None
    if not valid or any(char in '"\\' or char.isspace() or not char.isprintable() for char in url):
        raise ControlError(invalid_url)
    if not allow_legacy_port:
        try:
            valid_port = parsed.port != 0 and not parsed.netloc.endswith(":")
        except ValueError:
            valid_port = False
        if not valid_port:
            raise ControlError("HTTPS 地址中指定的端口必须是 1 到 65535 的整数。")


def empty() -> SubscriptionRegistry:
    return {"next_id": 1, "active_id": None, "subscriptions": []}


def load(path: Path) -> SubscriptionRegistry:
    if require_root_owned(path, stat.S_ISREG, missing_ok=True) is None:
        return empty()
    try:
        data = json.loads(path.read_bytes())
        rows = data["subscriptions"]
        ids = {row["id"] for row in rows}
        names = {row["name"] for row in rows}
        active = data["active_id"]
        if not (
            isinstance(rows, list) and len(ids) == len(names) == len(rows)
            and all(type(value) is int and value > 0 for value in ids)
            and type(data["next_id"]) is int and data["next_id"] > max(ids, default=0)
            and (active is None or type(active) is int and active in ids)
            and all(isinstance(name, str) and name.strip() and name.isprintable() for name in names)
        ):
            raise ValueError()
        for row in rows:
            check_url(row["url"], allow_legacy_port=True)
        return data
    except (ValueError, KeyError, TypeError, AttributeError, ControlError):
        raise ControlError("订阅表无效，未覆盖现有记录。") from None


@contextmanager
def staged(path, data):
    with tempfile.TemporaryDirectory(dir=path.parent) as directory:
        candidate = Path(directory) / "subscriptions.json"
        with candidate.open("x", encoding="utf-8") as stream:
            os.fchmod(stream.fileno(), 0o600)
            json.dump(data, stream, ensure_ascii=False, indent=2)
            stream.write("\n")
        yield candidate


def save(path, data):
    with staged(path, data) as candidate:
        os.replace(candidate, path)


def check_name(data, name, *, except_id=None):
    if not name.strip() or name.strip() != name or not name.isprintable():
        raise ControlError("订阅名称不能为空、含控制字符或首尾空白。")
    if any(row["name"] == name and row["id"] != except_id for row in data["subscriptions"]):
        raise ControlError("订阅名称已存在。")


def add(data: SubscriptionRegistry, name: str, url: str, *, allow_legacy_port=False) -> Subscription:
    check_name(data, name)
    check_url(url, allow_legacy_port=allow_legacy_port)
    row: Subscription = {"id": data["next_id"], "name": name, "url": url}
    data["subscriptions"].append(row)
    data["next_id"] += 1
    return row


def select(data: SubscriptionRegistry, *, name=None, identifier=None) -> Subscription:
    for row in data["subscriptions"]:
        if row["name"] == name or row["id"] == identifier:
            return row
    raise ControlError("未找到指定订阅。")


def migrate(path, legacy):
    if require_root_owned(legacy, stat.S_ISREG, missing_ok=True) is None:
        return
    url = legacy.read_text().rstrip("\r\n")
    data = load(path)
    if path.exists():
        if not any(row["url"] == url and row["id"] == data["active_id"] for row in data["subscriptions"]):
            raise ControlError("旧配置源与已有订阅表冲突；已保留两者，请管理员核对。")
    else:
        data["active_id"] = add(data, "default", url, allow_legacy_port=True)["id"]
        save(path, data)
    legacy.unlink()
