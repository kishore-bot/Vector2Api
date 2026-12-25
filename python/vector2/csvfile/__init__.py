"""CSV in and out, for typed rows.

    return csv_reply(self.orders.find(state="paid"), OrderLine, name="orders.csv")

    sheet = read_csv(request.body, NewOrder)
    await self.db.add_all([Order.of(row) for row in sheet.rows])
"""

from vector2.csvfile.export import csv_reply
from vector2.csvfile.read import CsvLimits, CsvRejected, LineError, Sheet, read_csv

__all__ = ["CsvLimits", "CsvRejected", "LineError", "Sheet", "csv_reply", "read_csv"]
