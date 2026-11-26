#!/usr/bin/env python3
"""RPG character registration with the state machine inside the script.

wamux-easy-bots runs: python3 cadastro.py <lid> <text>
The bot is configured with `output "json"`: stdout is {"actions": [...]},
and the actions are sent in order. No actions means no answer.
The state lives in SQLite next to the script, so several people can register
at once, even when the bot runs the script for them in parallel.
"""

import json
import sqlite3
import sys
from pathlib import Path

DB = Path(__file__).with_name("cadastro.sqlite")
CLASSES = ("guerreiro", "mago", "ladino")


def text(message: str, reply: bool = True) -> dict:
    return {"text": message, "reply": reply}


def handle(db: sqlite3.Connection, lid: str, message: str) -> list[dict]:
    db.execute(
        "CREATE TABLE IF NOT EXISTS player ("
        " lid TEXT PRIMARY KEY, step TEXT NOT NULL, name TEXT, class TEXT)"
    )
    row = db.execute("SELECT step, name FROM player WHERE lid = ?", (lid,)).fetchone()
    step, name = row if row else (None, None)

    if message.lower() == "!cadastro":
        if step == "done":
            return [text(f"Você já cadastrou {name}.")]
        db.execute("INSERT OR REPLACE INTO player (lid, step) VALUES (?, 'name')", (lid,))
        return [text("Qual o nome do personagem?")]

    if step == "name":
        if not 3 <= len(message) <= 30:
            return [text("O nome precisa ter de 3 a 30 letras. Qual o nome?")]
        db.execute("UPDATE player SET name = ?, step = 'class' WHERE lid = ?", (message, lid))
        return [text(f"Qual a classe de {message}? ({', '.join(CLASSES)})")]

    if step == "class":
        chosen = message.lower()
        if chosen not in CLASSES:
            return [text(f"Escolha uma destas: {', '.join(CLASSES)}.")]
        db.execute("UPDATE player SET class = ?, step = 'done' WHERE lid = ?", (chosen, lid))
        # Two messages that must arrive in this order.
        return [
            text(f"{name}, {chosen}, cadastrado!"),
            text("Mande !cadastro de novo quando quiser ver o seu personagem.", reply=False),
        ]

    # Anything else: no actions, so the bot stays quiet.
    return []


def main() -> None:
    lid, message = sys.argv[1], sys.argv[2].strip()
    with sqlite3.connect(DB, timeout=5) as db:
        actions = handle(db, lid, message)
    json.dump({"actions": actions}, sys.stdout, ensure_ascii=False)


if __name__ == "__main__":
    main()
