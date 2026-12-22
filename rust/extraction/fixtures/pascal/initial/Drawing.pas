unit Drawing;
interface
uses Colors;
type
  TCanvasWindow = class(TForm)
    procedure FillClick(Sender: TObject);
    procedure ClearClick(Sender: TObject);
  end;
implementation
{$R *.dfm}
procedure TCanvasWindow.FillClick(Sender: TObject);
begin
  ResetColors();
end;
procedure TCanvasWindow.ClearClick(Sender: TObject);
begin
  ResetColors();
end;
end.
