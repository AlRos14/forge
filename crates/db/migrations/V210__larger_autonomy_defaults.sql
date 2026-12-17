-- Only new Projects receive larger source defaults. Existing configured
-- Projects and Tasks retain their exact granted limits and consumption.
DROP TRIGGER project_autonomy_defaults_new_project;
CREATE TRIGGER project_autonomy_defaults_new_project
AFTER INSERT ON project
BEGIN
 INSERT INTO project_autonomy_defaults(project_id,max_turns,max_quality_requests,max_rework_rounds,max_route_requests,updated_at)
 VALUES(NEW.id,768,128,128,32,NEW.updated_at);
END;
