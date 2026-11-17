"""Three-engine contract for immutable DOCX admission records and write intent."""


def extend(direct, shared, inspect):
    direct("INSERT INTO jobs(id,tenant,state) VALUES ('doc_job_new','A','queued'),('doc_job_save','A','queued'),('doc_job_input','租户甲','queued')")
    direct("INSERT INTO artifacts(id,tenant) VALUES ('doc_source','租户甲')")
    shared('native_intent_insert', ('doc_job_new', 'hash-new', 'empty'))
    shared('native_intent_insert', ('doc_job_save', 'hash-save', 'document'))
    shared('native_intent_lookup', ('doc_job_new',), 'native_intent_new', ('hash-new',))
    shared('native_intent_lookup', ('doc_job_save',), 'native_intent_save', ('hash-save',))
    shared('document_write_new', ('doc_job_new', '通用模板副本', '通用模板副本'))
    shared('document_write_save', ('doc_job_save', 'doc_existing', 4))
    shared('document_write_lookup', ('doc_job_new',), 'document_write_new',
           ('new', '通用模板副本', None, None))
    shared('document_write_lookup', ('doc_job_save',), 'document_write_save',
           ('save', None, 'doc_existing', 4))
    shared('job_input_insert', ('doc_job_input', '租户甲', 'doc_source', None, None))
    inspect('document_input_tenant_and_pin',
            "SELECT tenant,artifact_id,CASE WHEN source_document_id IS NULL AND source_revision IS NULL THEN 1 ELSE 0 END FROM job_inputs WHERE job_id='doc_job_input'",
            ('租户甲', 'doc_source', 1))
    inspect('document_new_intent_preserves_name_key',
            "SELECT new_name_key FROM document_writes WHERE job_id='doc_job_new'",
            ('通用模板副本',))
