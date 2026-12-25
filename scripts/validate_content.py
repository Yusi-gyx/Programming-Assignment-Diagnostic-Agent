#!/usr/bin/env python3
"""Validate PADA offline content packs (content/lessons/*.json and content/drills/*.json).

Checks:
1. Valid JSON arrays and required fields for all lessons & drills.
2. Globally unique IDs within lessons and within drills.
3. Strict language namespace isolation: Rust/C/C++/Python knowledge points never cross files.
4. Valid PredictChallenge choice indices and non-trivial drill starter vs reference solutions.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

VALID_POINTS: dict[str, set[str]] = {
    "Rust": {
        "TypeSystem",
        "Mutability",
        "Syntax",
        "NameResolution",
        "Ownership",
        "Borrowing",
        "Lifetime",
        "Trait",
        "Generic",
        "Iterator",
        "Option",
        "Result",
        "PatternMatching",
        "Collection",
        "ErrorHandling",
        "AlgorithmLogic",
    },
    "C": {
        "C:Syntax",
        "C:Types",
        "C:Declarations",
        "C:Pointers",
        "C:MemoryManagement",
        "C:Arrays",
        "C:Strings",
        "C:Functions",
        "C:Preprocessor",
        "C:InputOutput",
        "C:Linkage",
        "C:AlgorithmLogic",
    },
    "Cpp": {
        "Cpp:Syntax",
        "Cpp:Types",
        "Cpp:Declarations",
        "Cpp:Templates",
        "Cpp:Oop",
        "Cpp:Pointers",
        "Cpp:References",
        "Cpp:MemoryManagement",
        "Cpp:Stl",
        "Cpp:Exceptions",
        "Cpp:ConstCorrectness",
        "Cpp:Linkage",
        "Cpp:AlgorithmLogic",
    },
    "Python": {
        "Python:Syntax",
        "Python:Indentation",
        "Python:Types",
        "Python:Declarations",
        "Python:DataStructures",
        "Python:Functions",
        "Python:Exceptions",
        "Python:Classes",
        "Python:Modules",
        "Python:Iterators",
        "Python:AlgorithmLogic",
    },
}

FILE_TO_LANG = {
    "rust.json": "Rust",
    "c.json": "C",
    "cpp.json": "Cpp",
    "python.json": "Python",
}


def validate_lessons(errors: list[str]) -> int:
    seen_ids: set[str] = set()
    ids_by_lang: dict[str, set[str]] = {lang: set() for lang in VALID_POINTS}
    prereqs_to_check: list[tuple[str, str, str]] = []
    total = 0
    lessons_dir = ROOT / "content" / "lessons"
    for filename, expected_lang in FILE_TO_LANG.items():
        path = lessons_dir / filename
        if not path.is_file():
            errors.append(f"Missing lesson pack: {path}")
            continue
        data = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(data, list) or not data:
            errors.append(f"{path}: must be a non-empty JSON array")
            continue
        for idx, item in enumerate(data):
            total += 1
            loc = f"{path.name}[{idx}]"
            lid = item.get("id")
            if not isinstance(lid, str) or not lid.strip():
                errors.append(f"{loc}: missing/empty id")
            elif lid in seen_ids:
                errors.append(f"{loc}: duplicate lesson id '{lid}'")
            else:
                seen_ids.add(lid)
                ids_by_lang[expected_lang].add(lid)

            lang = item.get("language")
            if lang != expected_lang:
                errors.append(f"{loc} ({lid}): language '{lang}' != expected '{expected_lang}'")

            kp = item.get("knowledge_point")
            if kp not in VALID_POINTS[expected_lang]:
                errors.append(f"{loc} ({lid}): invalid knowledge_point '{kp}' for {expected_lang}")

            prereqs = item.get("prerequisites", [])
            if not isinstance(prereqs, list):
                errors.append(f"{loc} ({lid}): prerequisites must be a list")
            else:
                for p in prereqs:
                    if not isinstance(p, str) or not p.strip():
                        errors.append(f"{loc} ({lid}): invalid prerequisite entry '{p}'")
                    else:
                        prereqs_to_check.append((expected_lang, str(lid), p))

            for field in ("title", "summary", "intuition", "bad_example", "good_example"):
                if not isinstance(item.get(field), str) or not item[field].strip():
                    errors.append(f"{loc} ({lid}): missing/empty '{field}'")

            pitfalls = item.get("common_pitfalls")
            if not isinstance(pitfalls, list) or not pitfalls:
                errors.append(f"{loc} ({lid}): common_pitfalls must be non-empty list")

            challenges = item.get("challenges")
            if not isinstance(challenges, list) or not challenges:
                errors.append(f"{loc} ({lid}): challenges must be non-empty list")
                continue
            for c_idx, ch in enumerate(challenges):
                cloc = f"{loc}.challenges[{c_idx}]"
                choices = ch.get("choices")
                correct = ch.get("correct_choice")
                behavior = ch.get("expected_behavior")
                if behavior not in {"compile_error", "runtime_error", "output"}:
                    errors.append(f"{cloc}: invalid expected_behavior '{behavior}'")
                if not isinstance(choices, list) or len(choices) < 2:
                    errors.append(f"{cloc}: choices must have >= 2 entries")
                elif not isinstance(correct, int) or not (0 <= correct < len(choices)):
                    errors.append(f"{cloc}: correct_choice '{correct}' out of range")
                if not isinstance(ch.get("code"), str) or not ch["code"].strip():
                    errors.append(f"{cloc}: missing/empty code")
    for expected_lang, lid, prereq in prereqs_to_check:
        if prereq == lid:
            errors.append(f"lesson '{lid}': self-referencing prerequisite")
        elif prereq not in ids_by_lang[expected_lang]:
            errors.append(
                f"lesson '{lid}': prerequisite '{prereq}' not found in {expected_lang} lessons"
            )
    return total


def validate_drills(errors: list[str]) -> int:
    seen_ids: set[str] = set()
    total = 0
    drills_dir = ROOT / "content" / "drills"
    for filename, expected_lang in FILE_TO_LANG.items():
        path = drills_dir / filename
        if not path.is_file():
            errors.append(f"Missing drill pack: {path}")
            continue
        data = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(data, list) or not data:
            errors.append(f"{path}: must be a non-empty JSON array")
            continue
        for idx, item in enumerate(data):
            total += 1
            loc = f"{path.name}[{idx}]"
            did = item.get("id")
            if not isinstance(did, str) or not did.strip():
                errors.append(f"{loc}: missing/empty id")
            elif did in seen_ids:
                errors.append(f"{loc}: duplicate drill id '{did}'")
            else:
                seen_ids.add(did)

            lang = item.get("language")
            if lang != expected_lang:
                errors.append(f"{loc} ({did}): language '{lang}' != expected '{expected_lang}'")

            kp = item.get("knowledge_point")
            if kp not in VALID_POINTS[expected_lang]:
                errors.append(f"{loc} ({did}): invalid knowledge_point '{kp}' for {expected_lang}")

            if item.get("difficulty") not in {"easy", "medium", "hard"}:
                errors.append(f"{loc} ({did}): invalid difficulty '{item.get('difficulty')}'")

            starter = item.get("starter_code", "")
            solution = item.get("reference_solution", "")
            if not isinstance(starter, str) or not starter.strip():
                errors.append(f"{loc} ({did}): empty starter_code")
            if not isinstance(solution, str) or not solution.strip():
                errors.append(f"{loc} ({did}): empty reference_solution")
            if starter.strip() == solution.strip():
                errors.append(f"{loc} ({did}): starter_code must differ from reference_solution")

            cases = item.get("test_cases")
            if not isinstance(cases, list) or not cases:
                errors.append(f"{loc} ({did}): test_cases must be non-empty list")
            else:
                for tc in cases:
                    for key in ("name", "input", "expected_output"):
                        if not isinstance(tc.get(key), str):
                            errors.append(f"{loc} ({did}): test_case missing string '{key}'")

            hints = item.get("hints")
            if not isinstance(hints, list) or len(hints) < 2:
                errors.append(f"{loc} ({did}): hints must have >= 2 progressive hints")
    return total


def main() -> int:
    errors: list[str] = []
    lesson_count = validate_lessons(errors)
    drill_count = validate_drills(errors)
    if errors:
        print("Content validation FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1
    print(f"OK: validated {lesson_count} lessons and {drill_count} drills across 4 languages.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
