"""MG.7a: the geolocation agent runtime (GEO-011, GEO-014, 13 §4, ADR-0033).

`jobs.job.investigation_id` links an investigation's rounds and tool calls to it, `geoint.investigation.agent`
holds the runtime's state, and the trail gets the `runtime` step kind.

Revision ID: 0012
Revises: 0010
Create Date: 2026-12-18 14:10:00

"""

from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa
from sqlalchemy.dialects import postgresql

# revision identifiers, used by Alembic. 0011 is reserved for MG.13 (overhaul plan): whichever of the
# two merges later points its down revision at the other.
revision: str = "0012"
down_revision: Union[str, Sequence[str], None] = "0010"
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None

_KINDS = "'triage', 'round', 'tool_call', 'tool_result', 'operator', 'solver'"


def upgrade() -> None:
    """Upgrade schema."""
    op.add_column(
        "investigation",
        sa.Column("agent", postgresql.JSONB(astext_type=sa.Text()), server_default="{}", nullable=False),
        schema="geoint",
    )
    op.add_column("job", sa.Column("investigation_id", sa.String(length=26), nullable=True), schema="jobs")
    op.create_foreign_key(
        op.f("fk_job_investigation_id_investigation"),
        "job",
        "investigation",
        ["investigation_id"],
        ["id"],
        source_schema="jobs",
        referent_schema="geoint",
        ondelete="SET NULL",
    )
    op.create_index(
        "ix_jobs_job_investigation_id",
        "job",
        ["investigation_id"],
        schema="jobs",
        postgresql_where=sa.text("investigation_id IS NOT NULL"),
    )
    op.drop_constraint(op.f("ck_step_kind"), "step", schema="geoint", type_="check")
    op.create_check_constraint(
        op.f("ck_step_kind"), "step", f"kind IN ({_KINDS}, 'runtime')", schema="geoint"
    )


def downgrade() -> None:
    """Downgrade schema."""
    op.execute("DELETE FROM geoint.step WHERE kind = 'runtime'")
    op.drop_constraint(op.f("ck_step_kind"), "step", schema="geoint", type_="check")
    op.create_check_constraint(op.f("ck_step_kind"), "step", f"kind IN ({_KINDS})", schema="geoint")
    op.drop_index("ix_jobs_job_investigation_id", table_name="job", schema="jobs")
    op.drop_constraint(op.f("fk_job_investigation_id_investigation"), "job", schema="jobs", type_="foreignkey")
    op.drop_column("job", "investigation_id", schema="jobs")
    op.drop_column("investigation", "agent", schema="geoint")
