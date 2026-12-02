' The language matrix's Visual Basic program (tests/language_matrix.rs): every
' VB concept the debugger must show, declared before the STOP line; what each
' must look like is concepts.json next to this file.
Imports System
Imports System.Collections.Generic

Public Class Order
    Public Property Id As Integer
    Public Property Customer As String
    Public Overrides Function ToString() As String
        Return $"Order({Id}, {Customer})"
    End Function
End Class

Public Enum Status
    Draft
    Paid
End Enum

Public Structure Point
    Public X As Integer
    Public Y As Integer
End Structure

Module Shop
    Function Total(items As List(Of Integer)) As Integer
        Dim sum As Integer = 0 ' INTO
        For i As Integer = 0 To items.Count - 1
            sum += items(i) ' LOOP
        Next
        Return sum
    End Function

    Sub Main()
        Dim count As Integer = 3
        Dim amount As Decimal = 19.99D
        Dim vip As Boolean = True
        Dim name As String = "VIP-7"
        Dim none As String = Nothing
        Dim nums As Integer() = {4, 5, 6}
        Dim items As New List(Of Integer) From {10, 20, 30}
        Dim prices As New Dictionary(Of String, Integer) From {{"tea", 4}}
        Dim order As New Order With {.Id = 7, .Customer = "ann"}
        Dim status As Status = Status.Paid
        Dim point As New Point With {.X = 1, .Y = 2}
        Dim maybe As Integer? = 5
        Dim day As New Date(2026, 12, 1)
        Dim square As Func(Of Integer, Integer) = Function(x) x * x
        Console.WriteLine("start") ' STOP
        Dim t As Integer = Total(items) ' CALL
        Console.WriteLine($"{name} {t} {count} {amount} {vip} {none} {nums.Length} {items.Count} {prices.Count} {order} {status} {point.X} {maybe} {day} {square(2)}") ' AFTER
    End Sub
End Module
