namespace Timora.Services;

public static class UserTimeZone
{
    public static DateTime ToUtc(DateTime localDateTime, string timeZoneId)
    {
        var timeZone = Resolve(timeZoneId);
        var unspecified = DateTime.SpecifyKind(localDateTime, DateTimeKind.Unspecified);
        return TimeZoneInfo.ConvertTimeToUtc(unspecified, timeZone);
    }

    public static DateTime ToLocal(DateTime utcDateTime, string timeZoneId)
    {
        var timeZone = Resolve(timeZoneId);
        var utc = DateTime.SpecifyKind(utcDateTime, DateTimeKind.Utc);
        return TimeZoneInfo.ConvertTimeFromUtc(utc, timeZone);
    }

    public static (DateTime StartUtc, DateTime EndUtc) GetUtcDayRange(
        DateTime localDate,
        string timeZoneId)
    {
        var start = localDate.Date;
        return (ToUtc(start, timeZoneId), ToUtc(start.AddDays(1), timeZoneId));
    }

    private static TimeZoneInfo Resolve(string timeZoneId)
    {
        try
        {
            return TimeZoneInfo.FindSystemTimeZoneById(timeZoneId);
        }
        catch (TimeZoneNotFoundException)
        {
            return TimeZoneInfo.Utc;
        }
        catch (InvalidTimeZoneException)
        {
            return TimeZoneInfo.Utc;
        }
    }
}
