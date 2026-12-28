"""The runs of agents as `vector2 pulse --agents` shows them: the app of docs/ai.md
with `[pulse]`, a model on this computer, a tool call, an approval and a failure."""

import json
import os
import subprocess
import sys

import pytest

pytest.importorskip("vector2.ai")
pytest.importorskip("vector2.agents")

import test_guide_ai as guide


def shown(folder, *words):
    done = subprocess.run([sys.executable, "-m", "vector2", "pulse", "--agents", *words], cwd=folder,
                          capture_output=True, text=True, timeout=60, env={**os.environ, "VECTOR_FLAVOR": "dev"})
    assert done.returncode == 0, (done.stdout, done.stderr)
    return done.stdout


def written(folder) -> str:
    files = (folder / ".vector" / "pulse" / "agents").glob("*.json")
    return "".join(one.read_text(encoding="utf-8") for one in files)


@pytest.mark.parametrize("texts", [False, True])
async def test_a_run_with_an_approval_and_a_failed_one_are_shown(tmp_path, monkeypatch, serving, texts):
    monkeypatch.setattr(guide, "PAGE", guide.changed(guide.PAGE, '"agents"]', '"agents", "pulse"]'))
    more = "\n[pulse]\nenabled = true\n" + ("[dev.pulse]\nenabled = true\nagent_texts = true\n" if texts else "")
    with guide.model() as (seen, url), guide.app_of_the_page(tmp_path, monkeypatch, url, more) as app:
        seen.text = "MARK-answer"
        async with serving(app) as (client, _):
            ann = client.bearer("ann-token")
            question = {"question": "Cancel order 7, MARK-question"}
            run = (await client.call("POST", "/help/ask", question, ann)).json
            assert run["state"] == "waiting", run
            first = json.loads(shown(tmp_path, "--json"))["agents"][0]
            assert (first["agent"], first["state"]) == ("Help.ask", "waiting"), first
            path = f"/help/approve?run={run['run']}&approval={run['waiting']['approval']}"
            assert (await client.call("POST", path, headers=ann)).json["state"] == "done"
            seen.status = 500
            assert (await client.call("POST", "/help/ask", question, ann)).json["state"] == "failed"
            failed, done = json.loads(shown(tmp_path, "--json"))["agents"]
            assert done["state"] == "done" and done["run"] == run["run"], done
            steps = [(one["kind"], one["name"], one["status"]) for one in done["steps"]]
            assert steps == [("model", "model", "done"), ("approval", "Orders.cancel", "asked"),
                             ("approval", "Orders.cancel", "approved"), ("tool", "Orders.cancel", "done"),
                             ("model", "model", "done")], steps
            assert done["input_tokens"] == 20 and done["output_tokens"] == 6, done
            assert failed["state"] == "failed" and failed["error"], failed
            plain = shown(tmp_path)
            assert "Help.ask  failed" in plain and "approval Orders.cancel  approved" in plain, plain
            files = written(tmp_path)
            assert ("MARK-question" in files, "MARK-answer" in files) == (texts, texts), files
            assert ('\\"order\\"' in files) == texts and "ann-token" not in files, files
