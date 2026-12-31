"""Serve out-of-band naming without advancing scripted workflow turns."""
import json


def serve_title(handler, payload):
    messages = payload.get("messages") or payload.get("input")
    if not isinstance(messages, list) or not messages:
        return False
    content = messages[-1].get("content")
    if not isinstance(content, str) or not content.startswith(
            "Name this conversation for the user's session list."):
        return False
    # A title must never acquire a screen frame, a live runtime block or
    # tool execution authority. Line protocols have no function schemas.
    assert "<runtime>" not in json.dumps(payload)
    if payload.get("tools"):
        assert payload["tool_choice"] in ("none", {"type": "none"})
    title = "Loopback task"
    if "input" in payload:
        response = {"status": "completed", "output": [{"type": "message", "content": [
            {"type": "output_text", "text": title}]}]}
    elif "system" in payload:
        response = {"stop_reason": "end_turn", "content": [{"type": "text", "text": title}]}
    else:
        response = {"choices": [{"finish_reason": "stop", "message": {"content": title}}]}
    body = json.dumps(response).encode()
    handler.send_response(200)
    handler.send_header("Content-Type", "application/json")
    handler.send_header("Content-Length", str(len(body)))
    handler.end_headers()
    handler.wfile.write(body)
    return True
