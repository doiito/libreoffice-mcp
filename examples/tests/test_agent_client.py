"""Client helper tests against the locked SDK; not server/MCP E2E evidence."""
import importlib.util
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest

SOURCE = Path(__file__).resolve().parents[1] / "agent_mcp.py"
SPEC = importlib.util.spec_from_file_location("agent_example", SOURCE)
AGENT = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(AGENT)


class ClientHelperTests(unittest.TestCase):
    def records(self, text):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "records.json"
            path.write_text(text)
            return AGENT.load_records(path)

    def test_number_value_keeps_decimal_lexeme_and_untyped_decimal_is_refused(self):
        records = self.records('[{"id":"one","values":{"amount":{"type":"number","value":9007199254740993.005}}}]')
        self.assertEqual(records[0]["values"]["amount"]["value"], "9007199254740993.005")
        with self.assertRaisesRegex(AGENT.AgentFailure, "UNTYPED_DECIMAL"):
            self.records('[{"id":"one","values":{"amount":1.005}}]')

    def test_nested_rows_preserve_decimal_lexemes_and_reject_ambiguous_values(self):
        value = self.records('[{"id":"one","values":{"rows":{"type":"rows","value":[{"items":{"type":"rows","value":[{"amount":{"type":"number","value":9007199254740993.005}}]}}]}}}]')
        self.assertEqual(value[0]['values']['rows']['value'][0]['items']['value'][0]['amount']['value'], '9007199254740993.005')
        with self.assertRaisesRegex(AGENT.AgentFailure, 'UNTYPED_DECIMAL'):
            self.records('[{"id":"one","values":{"rows":{"type":"rows","value":[{"amount":1.005}]}}}]')
        with self.assertRaisesRegex(AGENT.AgentFailure, 'INVALID_VALUE_SCHEMA'):
            self.records('[{"id":"one","values":{"a":{"type":"rows","value":[{"b":{"type":"rows","value":[{"c":{"type":"rows","value":[]}}]}}]}}}]')

    def test_duplicates_invalid_records_and_nonfinite_values_are_refused(self):
        for text in ['[{"id":"one","id":"two","values":{}}]',
                     '[{"id":"one","values":{"x":1,"x":2}}]',
                     '[{"id":"one","values":{}},{"id":"one","values":{}}]',
                     '[{"id":"one","values":{},"unknown":true}]',
                     '[{"id":"one","values":{"x":NaN}}]']:
            with self.subTest(text=text), self.assertRaises(AGENT.AgentFailure):
                self.records(text)

    def test_tool_error_message_does_not_enter_exception_or_logs(self):
        result = SimpleNamespace(structured_content={"code":"INVALID_VALUE","message":"private document text"}, content=[], is_error=True)
        with self.assertRaises(AGENT.AgentFailure) as error:
            AGENT.result_object(result)
        self.assertEqual(str(error.exception), "INVALID_VALUE")

    def test_response_budget_and_json_shape_are_enforced(self):
        for data in [[1,2], {"x":"a" * AGENT.MAX_RESULT_BYTES}]:
            result = SimpleNamespace(structured_content=data, content=[], is_error=False)
            with self.assertRaises(AGENT.AgentFailure):
                AGENT.result_object(result)
        with self.assertRaises(AGENT.AgentFailure):
            AGENT.json_load('{"x":1,"x":2}')

    def test_schema_validation_cannot_fetch_external_references(self):
        AGENT.reject_remote_schema_refs({"$ref":"#/$defs/value"})
        for schema in [{"$ref":"https://outside.example/schema"}, {"properties":{"x":{"$dynamicRef":"file:///private/key"}}}]:
            with self.assertRaisesRegex(AGENT.AgentFailure, "REMOTE_SCHEMA"):
                AGENT.reject_remote_schema_refs(schema)

class ArtifactContractTests(unittest.TestCase):
    def test_success_requires_matching_type_digest_and_positive_byte_size(self):
        artifact={"id":"out_01ARZ3NDEKTSV4RRFFQ69G5FAV","sha256":"a"*64,"size_bytes":100,"media_type":"application/pdf"}
        self.assertEqual(AGENT.artifact_metadata({"artifact":artifact},"application/pdf"),artifact)
        for update in [{"sha256":"not-a-digest"},{"size_bytes":True},{"size_bytes":0},{"media_type":"text/plain"}]:
            with self.assertRaises(AGENT.AgentFailure):
                AGENT.artifact_metadata({"artifact":{**artifact,**update}},"application/pdf")

    def test_unfilled_counts_are_retained_and_output_defects_refuse_success(self):
        summary={"filled_count":2,"unfilled_count":1,"defect_count":0}
        self.assertEqual(AGENT.fill_summary({"summary":summary}),summary)
        with self.assertRaisesRegex(AGENT.AgentFailure,"OUTPUT_DEFECTS"):
            AGENT.fill_summary({"summary":{**summary,"defect_count":1}})



class RecoveryContextTests(unittest.IsolatedAsyncioTestCase):
    async def test_terminal_failure_preserves_safe_code_and_job_context(self):
        class FailedJob(AGENT.DocumentAgent):
            async def call(self,name,arguments):
                if name=="lo_fill":return {"job_id":"job_known"}
                return {"state":"failed","error_code":self.code,"message":"private document text"}
        for code,expected in [("STORAGE_UNCERTAIN","STORAGE_UNCERTAIN"),("STORAGE_CAPACITY","STORAGE_CAPACITY"),("private secret\ntext","JOB_FAILED"),("A"*65,"JOB_FAILED"),(None,"JOB_FAILED")]:
            agent=FailedJob(None);agent.code=code
            with self.assertRaises(AGENT.AgentFailure) as failure:
                await agent.submit("lo_fill",{})
            self.assertEqual(str(failure.exception),expected)
            self.assertEqual(failure.exception.job_id,"job_known")

    async def test_transport_failure_retains_known_job_identity_for_recovery(self):
        from jsonschema import Draft202012Validator
        class BrokenTransport:
            async def call_tool(self, *args, **kwargs):
                raise RuntimeError("private network credentials must not be printed")
        agent = AGENT.DocumentAgent(BrokenTransport())
        agent.schemas["lo_job"] = Draft202012Validator({"type":"object"})
        with self.assertRaises(AGENT.AgentFailure) as failure:
            await agent.call("lo_job", {"op":"status", "job_id":"job_test"})
        self.assertEqual(str(failure.exception), "MCP_TRANSPORT_ERROR")
        class FailedPoll(AGENT.DocumentAgent):
            async def call(self, name, arguments):
                return {"job_id":"job_known"}
            async def wait_job(self, job_id):
                raise AGENT.AgentFailure("MCP_TRANSPORT_ERROR")
        agent = FailedPoll(None)
        with self.assertRaises(AGENT.AgentFailure) as failure:
            await agent.submit("lo_fill", {})
        self.assertEqual(failure.exception.job_id, "job_known")


if __name__ == "__main__":
    unittest.main()
