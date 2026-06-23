using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Migrations;

#nullable disable

namespace Timora.Data.Migrations;

[DbContext(typeof(ApplicationDbContext))]
[Migration("20260623211500_NormalizeReminderStatusDefaults")]
public sealed class NormalizeReminderStatusDefaults : Migration
{
    protected override void Up(MigrationBuilder migrationBuilder)
    {
        migrationBuilder.Sql(
            """
            UPDATE "Reminders"
            SET "Status" = CASE
                WHEN "IsSent" THEN 'Sent'
                ELSE 'Pending'
            END
            WHERE "Status" = '';

            ALTER TABLE "Reminders"
            ALTER COLUMN "Status" SET DEFAULT 'Pending';
            """);
    }

    protected override void Down(MigrationBuilder migrationBuilder)
    {
        migrationBuilder.Sql(
            """
            ALTER TABLE "Reminders"
            ALTER COLUMN "Status" SET DEFAULT '';
            """);
    }
}
