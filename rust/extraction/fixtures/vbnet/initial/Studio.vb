Imports Drawing
Public Module Studio
    Public Function Preview() As Integer
        Dim blueBrush As New BlueBrush()
        Return blueBrush.Shade()
    End Function
End Module
