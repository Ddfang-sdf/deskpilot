Add-Type -AssemblyName PresentationFramework
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase

$xaml = @"
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        Title="DeskPilot UIA Patterns" Width="520" Height="640">
  <ScrollViewer>
    <StackPanel Margin="16">
      <Button x:Name="InvokeButton" Content="Invoke Target" Margin="4" />
      <TextBlock x:Name="InvokeCounter" Text="Invoke Count 0" Margin="4" />
      <ListBox Margin="4">
        <ListBoxItem Content="Item A" />
        <ListBoxItem Content="Item B" />
      </ListBox>
      <TextBox AutomationProperties.Name="Edit Target" Margin="4" />
      <CheckBox Content="Toggle Target" IsChecked="False" Margin="4" />
      <TreeView Margin="4">
        <TreeViewItem Header="Expand Target" IsExpanded="False">
          <TreeViewItem Header="Child Value" />
        </TreeViewItem>
      </TreeView>
      <Slider Minimum="0" Maximum="100" Value="0" Width="240" Margin="4"
              AutomationProperties.Name="Range Target" />
      <ComboBox Margin="4" SelectedIndex="0">
        <ComboBoxItem Content="Item A" />
        <ComboBoxItem Content="Item B" />
      </ComboBox>
      <ScrollViewer Height="110" CanContentScroll="True" Margin="4"
                    AutomationProperties.Name="Scroll Target">
        <StackPanel>
          <TextBlock Text="Row 01" Height="30" /><TextBlock Text="Row 02" Height="30" />
          <TextBlock Text="Row 03" Height="30" /><TextBlock Text="Row 04" Height="30" />
          <TextBlock Text="Row 05" Height="30" /><TextBlock Text="Row 06" Height="30" />
          <TextBlock Text="Row 07" Height="30" /><TextBlock Text="Row 08" Height="30" />
          <TextBlock Text="Row 09" Height="30" /><TextBlock Text="Row 10" Height="30" />
        </StackPanel>
      </ScrollViewer>
      <TextBlock Text="Plain Text" Margin="4" />
    </StackPanel>
  </ScrollViewer>
</Window>
"@
$window = [Windows.Markup.XamlReader]::Parse($xaml)
$invokeButton = $window.FindName("InvokeButton")
$invokeCounter = $window.FindName("InvokeCounter")
$invokeButton.Add_Click({ $invokeCounter.Text = "Invoke Count 1" })
$window.Show()
[System.Windows.Threading.Dispatcher]::Run()
