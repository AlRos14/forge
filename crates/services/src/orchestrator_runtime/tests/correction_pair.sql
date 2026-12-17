CREATE TABLE task_coordination(task_id, mode, coordinator_actor_kind, coordinator_actor_id,
    authorization_version, revoked_at, team_stale, envelope_json);
CREATE TABLE task_dispatch(task_id, state, version);
CREATE TABLE task_lifecycle(task_id, state);
CREATE TABLE task_review_policy_revision(task_id, revision, state, policy_json);
CREATE TABLE work_unit(id, task_id, status, version, requires_integration, provenance_kind,
    provenance_id, created_by_kind, created_by_id, assigned_actor_kind, created_at, updated_at);
CREATE TABLE execution(id, task_id, work_unit_id, work_unit_version, status);
CREATE TABLE review_range_report(task_id, repo_id, report_artifact_id, checkpoint_id);
CREATE TABLE review_checkpoint(id, task_id, repo_id, policy_revision, state);
CREATE TABLE review_rework_round(task_id, report_artifact_id, created_by_kind, created_by_id, request_id);
CREATE TABLE review_correction_link(task_id, repo_id, correction_work_unit_id, report_artifact_id, finding_id);
CREATE TABLE review_finding_triage(task_id, report_artifact_id, finding_id, request_id, authorization_version, disposition);
CREATE TABLE review_finding_location(task_id, finding_id, path);
CREATE TABLE work_unit_repository_integration(id, task_id, repo_id, work_unit_id,
    work_unit_integration_id, target_before_sha, target_after_sha, outcome, finished_at);
CREATE TABLE work_unit_auto_integration_receipt(task_id, work_unit_id, work_unit_version,
    work_unit_integration_id, source_kind, state, authorization_version, dispatch_version);
CREATE TABLE domain_event(id, scope_type, scope_id, event_type, entity_type, entity_id, actor_type, payload_json);

INSERT INTO task_coordination VALUES ('t','prepare_and_execute','agent','coord',7,NULL,0,
    '{"allow_integration":true,"orchestrator_reviews_findings":true}');
INSERT INTO task_dispatch VALUES ('t','running',2);
INSERT INTO task_lifecycle VALUES ('t','active');
INSERT INTO task_review_policy_revision VALUES ('t',4,'current','{"trigger_mode":"auto"}');
INSERT INTO work_unit VALUES
    ('first','t','completed',3,1,'artifact','a','agent','coord','agent',datetime('now','-6 minutes'),datetime('now','-2 minutes')),
    ('next','t','open',1,1,'artifact','b','agent','coord','agent',datetime('now','-4 minutes'),datetime('now','-1 minute'));
INSERT INTO execution VALUES ('x','t','first',2,'completed'),('y','t','next',1,'running');
INSERT INTO review_range_report VALUES ('t','r','a','cp'),('t','r','b','cp2');
INSERT INTO review_checkpoint VALUES ('cp','t','r',4,'reviewed'),('cp2','t','r',4,'reviewed');
INSERT INTO review_rework_round VALUES ('t','a','agent','coord','request');
INSERT INTO review_correction_link VALUES ('t','r','first','a','one'),('t','r','next','b','two');
INSERT INTO review_finding_triage VALUES ('t','a','one','request',7,'correct'),('t','b','two','req2',7,'correct');
INSERT INTO review_finding_location VALUES ('t','one','shared.py'),('t','two','shared.py');
INSERT INTO work_unit_repository_integration VALUES
    ('child','t','r','first','i','base','head','success',datetime('now','-1 minute'));
INSERT INTO work_unit_auto_integration_receipt VALUES ('t','first',3,'i','range_correction','succeeded',7,2);
INSERT INTO domain_event VALUES
    ('exec','task','t','execution.completed','execution','x','agent','{"work_unit_id":"first"}'),
    ('work','task','t','work_unit.completed','work_unit','first','system','{"work_unit_id":"first","version":3}'),
    ('land','task','t','work_unit.integration_succeeded','work_unit_integration','i','human','{"work_unit_id":"first"}'),
    ('fail','task','t','work_unit.integration_failed','work_unit_integration','i','human','{"work_unit_id":"first"}'),
    ('help','task','t','message.created','message','m','human','{"work_unit_id":"first"}');
