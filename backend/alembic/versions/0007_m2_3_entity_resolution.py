"""M2.3: entity resolution, graph.merge_suggestion and graph.merge_log (03 §4, GRAPH-003/004).

Revision ID: 0007
Revises: 0006
Create Date: 2026-10-11 10:40:00

"""

from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa

# revision identifiers, used by Alembic.
revision: str = "0007"
down_revision: Union[str, Sequence[str], None] = "0006"
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    """Upgrade schema."""
    # Nothing was merged before this revision, so every entity's own schema is the one it shows.
    op.add_column("entity", sa.Column("base_schema", sa.String(length=80), nullable=True), schema="graph")
    op.execute("UPDATE graph.entity SET base_schema = schema")
    op.alter_column("entity", "base_schema", nullable=False, schema="graph")
    op.create_index(
        "ix_graph_entity_merged_into",
        "entity",
        ["merged_into"],
        unique=False,
        schema="graph",
        postgresql_where=sa.text("merged_into IS NOT NULL"),
    )
    op.create_table(
        "merge_suggestion",
        sa.Column("id", sa.String(length=26), nullable=False),
        sa.Column("case_id", sa.String(length=26), nullable=False),
        sa.Column("entity_a", sa.String(length=80), nullable=False),
        sa.Column("entity_b", sa.String(length=80), nullable=False),
        sa.Column("reason", sa.Text(), nullable=False),
        sa.Column("score", sa.REAL(), nullable=False),
        sa.Column("status", sa.String(length=20), server_default="open", nullable=False),
        sa.Column("created_at", sa.DateTime(timezone=True), server_default=sa.text("now()"), nullable=False),
        sa.Column("updated_at", sa.DateTime(timezone=True), server_default=sa.text("now()"), nullable=False),
        sa.CheckConstraint("entity_a < entity_b", name=op.f("ck_merge_suggestion_pair_order")),
        sa.CheckConstraint(
            "status IN ('open', 'accepted', 'rejected')", name=op.f("ck_merge_suggestion_status")
        ),
        sa.ForeignKeyConstraint(
            ["case_id"], ["core.case.id"], name=op.f("fk_merge_suggestion_case_id_case"), ondelete="CASCADE"
        ),
        sa.ForeignKeyConstraint(
            ["entity_a"],
            ["graph.entity.id"],
            name=op.f("fk_merge_suggestion_entity_a_entity"),
            ondelete="CASCADE",
        ),
        sa.ForeignKeyConstraint(
            ["entity_b"],
            ["graph.entity.id"],
            name=op.f("fk_merge_suggestion_entity_b_entity"),
            ondelete="CASCADE",
        ),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_merge_suggestion")),
        schema="graph",
    )
    op.create_index(
        "ix_graph_merge_suggestion_case_id_status",
        "merge_suggestion",
        ["case_id", "status"],
        unique=False,
        schema="graph",
    )
    op.create_index(
        op.f("ix_graph_merge_suggestion_entity_b"),
        "merge_suggestion",
        ["entity_b"],
        unique=False,
        schema="graph",
    )
    op.create_index(
        "uq_graph_merge_suggestion_pair",
        "merge_suggestion",
        ["entity_a", "entity_b"],
        unique=True,
        schema="graph",
    )
    op.create_table(
        "merge_log",
        sa.Column("id", sa.String(length=26), nullable=False),
        sa.Column("case_id", sa.String(length=26), nullable=False),
        sa.Column("kept_id", sa.String(length=80), nullable=False),
        sa.Column("merged_id", sa.String(length=80), nullable=False),
        sa.Column("actor", sa.String(length=80), nullable=False),
        sa.Column("reason", sa.Text(), nullable=False),
        sa.Column("suggestion_id", sa.String(length=26), nullable=True),
        sa.Column("ts", sa.DateTime(timezone=True), server_default=sa.text("now()"), nullable=False),
        sa.Column("undone_at", sa.DateTime(timezone=True), nullable=True),
        sa.ForeignKeyConstraint(
            ["case_id"], ["core.case.id"], name=op.f("fk_merge_log_case_id_case"), ondelete="CASCADE"
        ),
        sa.ForeignKeyConstraint(
            ["kept_id"], ["graph.entity.id"], name=op.f("fk_merge_log_kept_id_entity"), ondelete="CASCADE"
        ),
        sa.ForeignKeyConstraint(
            ["merged_id"], ["graph.entity.id"], name=op.f("fk_merge_log_merged_id_entity"), ondelete="CASCADE"
        ),
        sa.ForeignKeyConstraint(
            ["suggestion_id"],
            ["graph.merge_suggestion.id"],
            name=op.f("fk_merge_log_suggestion_id_merge_suggestion"),
            ondelete="SET NULL",
        ),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_merge_log")),
        schema="graph",
    )
    op.create_index(
        op.f("ix_graph_merge_log_case_id"), "merge_log", ["case_id"], unique=False, schema="graph"
    )
    op.create_index(
        op.f("ix_graph_merge_log_kept_id"), "merge_log", ["kept_id"], unique=False, schema="graph"
    )
    op.create_index(
        "uq_graph_merge_log_merged_id",
        "merge_log",
        ["merged_id"],
        unique=True,
        schema="graph",
        postgresql_where=sa.text("undone_at IS NULL"),
    )
    # New tables pick up 0006's default privileges for heimdall_app.


def downgrade() -> None:
    """Downgrade schema. Merges are dissolved first: before 0007 a merged-away entity is hidden
    everywhere and a root shows only its own statements, so every entity goes back to its own
    schema and stands alone. Captions and edges still reflect the merges until something rebuilds
    them (any write to the entity does)."""
    op.execute("UPDATE graph.entity SET schema = base_schema, merged_into = NULL")
    op.drop_index("uq_graph_merge_log_merged_id", table_name="merge_log", schema="graph")
    op.drop_index(op.f("ix_graph_merge_log_kept_id"), table_name="merge_log", schema="graph")
    op.drop_index(op.f("ix_graph_merge_log_case_id"), table_name="merge_log", schema="graph")
    op.drop_table("merge_log", schema="graph")
    op.drop_index("uq_graph_merge_suggestion_pair", table_name="merge_suggestion", schema="graph")
    op.drop_index(op.f("ix_graph_merge_suggestion_entity_b"), table_name="merge_suggestion", schema="graph")
    op.drop_index("ix_graph_merge_suggestion_case_id_status", table_name="merge_suggestion", schema="graph")
    op.drop_table("merge_suggestion", schema="graph")
    op.drop_index("ix_graph_entity_merged_into", table_name="entity", schema="graph")
    op.drop_column("entity", "base_schema", schema="graph")
