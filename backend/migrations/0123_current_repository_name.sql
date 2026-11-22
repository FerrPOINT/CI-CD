-- Catalog identity is the only owner of the current public Git name.
LOCK TABLE repository_catalog, repository_aliases, repositories
    IN SHARE ROW EXCLUSIVE MODE;

CREATE UNIQUE INDEX repository_catalog_unbound_slug
    ON repository_catalog(slug) WHERE group_id IS NULL;

CREATE FUNCTION forge_repository_public_id(public_name text)
RETURNS uuid LANGUAGE sql STABLE STRICT AS $$
    SELECT id FROM repository_catalog
    WHERE group_id IS NULL AND slug=public_name AND strpos(public_name,'/')=0
    UNION ALL
    SELECT r.id FROM git_groups g
    JOIN repository_catalog r ON r.group_id=g.id
    WHERE g.slug=split_part(public_name,'/',1)
      AND r.slug=substr(public_name,strpos(public_name,'/')+1)
      AND strpos(public_name,'/')>0;
$$;

ALTER FUNCTION forge_legacy_repository_catalog() RENAME TO forge_repository_catalog_created;
CREATE OR REPLACE FUNCTION forge_repository_catalog_created()
RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO repository_catalog(id,slug,kind,storage_name)
    VALUES(NEW.id,NEW.name,'hosted',NEW.name);
    RETURN NEW;
END $$;
ALTER TRIGGER legacy_repository_catalog ON repositories RENAME TO repository_catalog_created;

-- Retire only this table category without replacing unrelated owner guards.
DO $retire_alias_guard$
DECLARE definition text;
BEGIN
    definition := pg_get_functiondef('forge_namespace_mutation_guard()'::regprocedure);
    IF strpos(definition, '''repository_aliases'',')=0 THEN
        RAISE EXCEPTION 'repository_alias_guard_shape_changed';
    END IF;
    EXECUTE replace(definition, '''repository_aliases'',', '');
END
$retire_alias_guard$;

DROP TABLE repository_aliases;
