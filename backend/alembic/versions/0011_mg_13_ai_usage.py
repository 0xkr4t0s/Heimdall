"""MG.13: core.ai_usage, the AI spend ledger behind the caps per case and per day (AI-011).

Applied after 0012 (MG.7a), which merged first on top of 0010; the numbers are the reserved ones.

Revision ID: 0011
Revises: 0012
Create Date: 2026-12-18 14:40:00

"""

from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa

# revision identifiers, used by Alembic. 0012 (MG.7a) merged first, so this one, though numbered
# lower, comes after it.
revision: str = "0011"
down_revision: Union[str, Sequence[str], None] = "0012"
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    """Upgrade schema."""
    # The new table picks up 0001's default privileges for heimdall_app in schema core.
    op.create_table(
        "ai_usage",
        sa.Column("id", sa.BigInteger(), sa.Identity(always=False), nullable=False),
        sa.Column("ts", sa.DateTime(timezone=True), server_default=sa.text("now()"), nullable=False),
        sa.Column("case_id", sa.String(length=26), nullable=True),
        sa.Column("job_id", sa.String(length=26), nullable=True),
        sa.Column("run_id", sa.String(length=26), nullable=True),
        sa.Column("adapter", sa.String(length=80), nullable=False),
        sa.Column("provider", sa.String(length=20), nullable=False),
        sa.Column("model", sa.String(length=120), nullable=False),
        sa.Column("prompt", sa.String(length=120), nullable=False),
        sa.Column("hosted", sa.Boolean(), nullable=False),
        sa.Column("images", sa.Integer(), server_default="0", nullable=False),
        sa.Column("image_tokens", sa.BigInteger(), server_default="0", nullable=False),
        sa.Column("input_tokens", sa.BigInteger(), server_default="0", nullable=False),
        sa.Column("output_tokens", sa.BigInteger(), server_default="0", nullable=False),
        sa.Column("cost_micros", sa.BigInteger(), nullable=True),
        sa.Column("pending", sa.Boolean(), server_default="true", nullable=False),
        sa.ForeignKeyConstraint(
            ["case_id"], ["core.case.id"], name=op.f("fk_ai_usage_case_id_case"), ondelete="SET NULL"
        ),
        sa.ForeignKeyConstraint(
            ["job_id"], ["jobs.job.id"], name=op.f("fk_ai_usage_job_id_job"), ondelete="SET NULL"
        ),
        sa.ForeignKeyConstraint(
            ["run_id"],
            ["jobs.adapter_run.id"],
            name=op.f("fk_ai_usage_run_id_adapter_run"),
            ondelete="SET NULL",
        ),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_ai_usage")),
        schema="core",
    )
    op.create_index(op.f("ix_core_ai_usage_case_id"), "ai_usage", ["case_id"], unique=False, schema="core")
    op.create_index(op.f("ix_core_ai_usage_job_id"), "ai_usage", ["job_id"], unique=False, schema="core")
    op.create_index(
        "ix_ai_usage_ts_hosted",
        "ai_usage",
        ["ts"],
        unique=False,
        schema="core",
        postgresql_where=sa.text("hosted"),
    )


def downgrade() -> None:
    """Downgrade schema."""
    op.drop_index("ix_ai_usage_ts_hosted", table_name="ai_usage", schema="core", postgresql_where=sa.text("hosted"))
    op.drop_index(op.f("ix_core_ai_usage_job_id"), table_name="ai_usage", schema="core")
    op.drop_index(op.f("ix_core_ai_usage_case_id"), table_name="ai_usage", schema="core")
    op.drop_table("ai_usage", schema="core")
