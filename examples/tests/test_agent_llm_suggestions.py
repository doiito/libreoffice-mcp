import importlib.util
from pathlib import Path
import sys
import unittest

SOURCE = Path(__file__).resolve().parents[1] / "agent_llm_suggestions.py"
sys.path.insert(0, str(SOURCE.parent))
try:
    SPEC = importlib.util.spec_from_file_location("agent_llm_example", SOURCE)
    AGENT = importlib.util.module_from_spec(SPEC)
    SPEC.loader.exec_module(AGENT)
finally:
    sys.path.pop(0)


class SuggestionWorkflowTests(unittest.TestCase):
    def test_automatic_and_confirmed_values_are_selected_without_forging_source(self):
        preview = {"suggestion_preview": {"suggestions": [
            {"tag": "customer", "value": "Model Customer", "grade": "context_hit",
             "high_risk": False, "confirmation_required": False, "automatic_eligible": True},
            {"tag": "amount", "value": "100 USD", "grade": "context_hit",
             "high_risk": True, "confirmation_required": True, "automatic_eligible": False},
        ]}}
        values, review = AGENT.select_values(preview, {"amount": "101 USD"})
        self.assertEqual(values, {"customer": "Model Customer", "amount": "101 USD"})
        self.assertEqual([row["confirmed"] for row in review], [False, True])

    def test_high_risk_or_uncertain_value_stops_without_confirmation(self):
        preview = {"suggestion_preview": {"suggestions": [{
            "tag": "amount", "value": "100 USD", "automatic_eligible": False,
            "high_risk": True, "confirmation_required": True,
        }]}}
        with self.assertRaisesRegex(AGENT.AgentFailure, "CONFIRMATION_REQUIRED"):
            AGENT.select_values(preview, {})


if __name__ == "__main__":
    unittest.main()
