CREATE FUNCTION forge_notify_outbox_delivery() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    delivery outbox_messages;
BEGIN
    IF TG_OP = 'DELETE' THEN
        delivery := OLD;
    ELSE
        delivery := NEW;
    END IF;
    IF delivery.project_id IS NOT NULL THEN
        PERFORM pg_notify('outbox_delivery_changed', delivery.project_id::text);
    END IF;
    IF TG_OP = 'UPDATE' AND OLD.project_id IS DISTINCT FROM NEW.project_id AND OLD.project_id IS NOT NULL THEN
        PERFORM pg_notify('outbox_delivery_changed', OLD.project_id::text);
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER outbox_delivery_changed
AFTER INSERT OR DELETE OR UPDATE OF project_id, channel, destination, attempts, next_attempt_at, delivered_at, failed_at, last_error
ON outbox_messages FOR EACH ROW EXECUTE FUNCTION forge_notify_outbox_delivery();
