using System;
using Microsoft.EntityFrameworkCore.Migrations;

#nullable disable

namespace Timora.Data.Migrations
{
    /// <inheritdoc />
    public partial class ExpandReminderDeliveryState : Migration
    {
        /// <inheritdoc />
        protected override void Up(MigrationBuilder migrationBuilder)
        {
            migrationBuilder.DropIndex(
                name: "IX_FocusProcesses_UserId",
                table: "FocusProcesses");

            migrationBuilder.AddColumn<int>(
                name: "AttemptCount",
                table: "Reminders",
                type: "integer",
                nullable: false,
                defaultValue: 0);

            migrationBuilder.AddColumn<DateTime>(
                name: "LastAttemptAtUtc",
                table: "Reminders",
                type: "timestamp with time zone",
                nullable: true);

            migrationBuilder.AddColumn<string>(
                name: "LastError",
                table: "Reminders",
                type: "character varying(1000)",
                maxLength: 1000,
                nullable: true);

            migrationBuilder.AddColumn<string>(
                name: "Status",
                table: "Reminders",
                type: "character varying(32)",
                maxLength: 32,
                nullable: false,
                defaultValue: "Pending");

            migrationBuilder.Sql(
                """
                UPDATE "Reminders"
                SET "Status" = CASE
                    WHEN "IsSent" THEN 'Sent'
                    ELSE 'Pending'
                END;
                """);

            migrationBuilder.CreateIndex(
                name: "IX_Reminders_Status_RemindAtUtc",
                table: "Reminders",
                columns: new[] { "Status", "RemindAtUtc" });

            migrationBuilder.CreateIndex(
                name: "IX_FocusProcesses_UserId_CreatedAtUtc",
                table: "FocusProcesses",
                columns: new[] { "UserId", "CreatedAtUtc" });

            migrationBuilder.CreateIndex(
                name: "IX_FocusProcesses_UserId_DueDateUtc",
                table: "FocusProcesses",
                columns: new[] { "UserId", "DueDateUtc" });
        }

        /// <inheritdoc />
        protected override void Down(MigrationBuilder migrationBuilder)
        {
            migrationBuilder.DropIndex(
                name: "IX_Reminders_Status_RemindAtUtc",
                table: "Reminders");

            migrationBuilder.DropIndex(
                name: "IX_FocusProcesses_UserId_CreatedAtUtc",
                table: "FocusProcesses");

            migrationBuilder.DropIndex(
                name: "IX_FocusProcesses_UserId_DueDateUtc",
                table: "FocusProcesses");

            migrationBuilder.DropColumn(
                name: "AttemptCount",
                table: "Reminders");

            migrationBuilder.DropColumn(
                name: "LastAttemptAtUtc",
                table: "Reminders");

            migrationBuilder.DropColumn(
                name: "LastError",
                table: "Reminders");

            migrationBuilder.DropColumn(
                name: "Status",
                table: "Reminders");

            migrationBuilder.CreateIndex(
                name: "IX_FocusProcesses_UserId",
                table: "FocusProcesses",
                column: "UserId");
        }
    }
}
